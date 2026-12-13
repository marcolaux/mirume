//! GPU develop engine (`wgpu 30`):
//! - Precompiled compute and render pipelines (`DevelopPipelines`).
//! - Cached proxy moments with two-stage reduction and **mip-level-1 drag mode**
//!   (`MomentsQuality::Drag` for ~2 ms WB drags on 100 MP; `MomentsQuality::Full`
//!   on release and export).
//! - Self-guided filter `(a, b)` coefficient cache.
//! - Fast Local Laplacian (Aubry et al. 2014) unit-strength delta field cache
//!   (clarity slider drag costs 0 compute passes!).
//! - Workgroup-privatised 256-bin GPU histogram (4 KiB readback).
//! - Live `Rgba16Float` viewport render pass and 256²/2048² tiled export.

use std::time::Instant;

use mirume_gpu::wgpu;

use crate::cpu::{
    Histogram, MomentsQuality, choose_proxy_level, llap_levels, mip_level_count, mip_size,
};
use crate::params::{
    DevelopPlan, DevelopUniforms, GuidedUniforms, LLAP_MAX_LOG, LLAP_MIN_LOG, LLAP_SAMPLES,
    LaplacianUniforms,
};
use crate::recipe::EditRecipe;
use crate::tiles::{RgbaTile, TILE_SIZE, TileImage, srgb_to_linear};

pub(crate) const COMMON_WGSL: &str = include_str!("shaders/common.wgsl");
pub(crate) const MIP_WGSL: &str = include_str!("shaders/mip.wgsl");
pub(crate) const GUIDED_WGSL: &str = include_str!("shaders/guided.wgsl");
pub(crate) const LAPLACIAN_WGSL: &str = include_str!("shaders/laplacian.wgsl");
pub(crate) const VIEW_WGSL: &str = include_str!("shaders/view.wgsl");
pub(crate) const EXPORT_WGSL: &str = include_str!("shaders/export.wgsl");
pub(crate) const HISTOGRAM_WGSL: &str = include_str!("shaders/histogram.wgsl");
pub(crate) const DEBUG_WGSL: &str = include_str!("shaders/debug.wgsl");

/// Viewport placement for the live develop render pass.
#[derive(Clone, Copy, Debug)]
pub enum DevelopView {
    /// Fits the oriented image inside the viewport with letterboxing.
    Fit,
    /// Custom destination rectangle `[x, y, w, h]` in physical viewport pixels
    /// (matching `mirume_viewer::image_rect`), plus whether to sample level 0 directly.
    Rect { rect: [f32; 4], actual_pixels: bool },
}

/// Statistics for one frame prepared by [`DevelopEngine`].
#[derive(Clone, Copy, Debug, Default)]
pub struct PrepareStats {
    pub rebuilt_moments: bool,
    pub rebuilt_guided: bool,
    pub rebuilt_llap: bool,
    pub moments_quality: MomentsQuality,
}

/// Statistics for a full-resolution tiled GPU export.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExportStats {
    pub tiles: u32,
    pub tile_size: u32,
    pub wall_ms: f64,
}

fn compute_pipe(device: &wgpu::Device, source: &str, entry: &str) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(entry),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: None,
        module: &module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn storage_tex(
    device: &wgpu::Device,
    label: &str,
    (w, h): (u32, u32),
    format: wgpu::TextureFormat,
    extra: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING | extra,
        view_formats: &[],
    })
}

fn view_of(tex: &wgpu::Texture) -> wgpu::TextureView {
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    entries: &[(u32, wgpu::BindingResource<'_>)],
) -> wgpu::BindGroup {
    let entries: Vec<wgpu::BindGroupEntry<'_>> = entries
        .iter()
        .map(|(binding, resource)| wgpu::BindGroupEntry { binding: *binding, resource: resource.clone() })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
}

#[inline]
fn groups(w: u32, h: u32) -> (u32, u32) {
    (w.div_ceil(16), h.div_ceil(16))
}

/// Precompiled develop pipelines shared across image loads (eliminates first-drag shader stutter).
pub struct DevelopPipelines {
    mip: wgpu::ComputePipeline,
    debug: wgpu::ComputePipeline,
    guided_prep: wgpu::ComputePipeline,
    guided_prep_full: wgpu::ComputePipeline,
    guided_reduce: wgpu::ComputePipeline,
    guided_box_h: wgpu::ComputePipeline,
    guided_box_v: wgpu::ComputePipeline,
    guided_coef: wgpu::ComputePipeline,
    llap_clear: wgpu::ComputePipeline,
    llap_down: wgpu::ComputePipeline,
    llap_remap: wgpu::ComputePipeline,
    llap_accum: wgpu::ComputePipeline,
    llap_collapse: wgpu::ComputePipeline,
    export: wgpu::ComputePipeline,
    histogram: wgpu::ComputePipeline,
    view_module: wgpu::ShaderModule,
    sampler: wgpu::Sampler,
}

impl DevelopPipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        let view_src = format!("{COMMON_WGSL}\n{VIEW_WGSL}");
        let export_src = format!("{COMMON_WGSL}\n{EXPORT_WGSL}");
        let hist_src = format!("{COMMON_WGSL}\n{HISTOGRAM_WGSL}");

        let view_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop view"),
            source: wgpu::ShaderSource::Wgsl(view_src.into()),
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("develop source"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        Self {
            mip: compute_pipe(device, MIP_WGSL, "main"),
            debug: compute_pipe(device, DEBUG_WGSL, "main"),
            guided_prep: compute_pipe(device, GUIDED_WGSL, "prep"),
            guided_prep_full: compute_pipe(device, GUIDED_WGSL, "prep_full"),
            guided_reduce: compute_pipe(device, GUIDED_WGSL, "reduce"),
            guided_box_h: compute_pipe(device, GUIDED_WGSL, "box_h"),
            guided_box_v: compute_pipe(device, GUIDED_WGSL, "box_v"),
            guided_coef: compute_pipe(device, GUIDED_WGSL, "coef"),
            llap_clear: compute_pipe(device, LAPLACIAN_WGSL, "clear_zero"),
            llap_down: compute_pipe(device, LAPLACIAN_WGSL, "gauss_down"),
            llap_remap: compute_pipe(device, LAPLACIAN_WGSL, "remap"),
            llap_accum: compute_pipe(device, LAPLACIAN_WGSL, "accum_lap"),
            llap_collapse: compute_pipe(device, LAPLACIAN_WGSL, "collapse"),
            export: compute_pipe(device, &export_src, "main"),
            histogram: compute_pipe(device, &hist_src, "main"),
            view_module,
            sampler,
        }
    }

    fn make_view_pipeline(&self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("develop view"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &self.view_module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.view_module,
                entry_point: Some("fs"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }
}

struct GuidedResources {
    proxy_size: (u32, u32),
    proxy_level: u32,
    /// 0..2 scratch & final `(a, b)` in `[2]`; `[3]` holds cached `(mean_I, mean_I²)` moments.
    textures: [wgpu::Texture; 4],
    uniform: wgpu::Buffer,
    /// Moments pass for `MomentsQuality::Full` (level 0 -> [stage ->] moments[3]).
    moments_full: MomentsPass,
    /// Moments pass for `MomentsQuality::Drag` (mip level 1 -> [stage ->] moments[3]).
    moments_drag: MomentsPass,
    /// Guided steps: box_h(3->1), box_v(1->2), coef(2->0), box_h(0->1), box_v(1->2).
    steps: [wgpu::BindGroup; 5],
}

enum MomentsPass {
    Direct { pipe_full: bool, bind: wgpu::BindGroup },
    TwoStage { stage_size: (u32, u32), _stage_tex: wgpu::Texture, prep: wgpu::BindGroup, reduce: wgpu::BindGroup },
}

struct LaplacianResources {
    n_levels: usize,
    sizes: Vec<(u32, u32)>,
    k_uniforms: [wgpu::Buffer; LLAP_SAMPLES],
    _g_pyr: Vec<wgpu::Texture>,
    _r_pyr: Vec<wgpu::Texture>,
    _acc_a: Vec<wgpu::Texture>,
    _acc_b: Vec<wgpu::Texture>,
    collapse_pyr: Vec<wgpu::Texture>,
    // Prebuilt bind groups so recomputing Local Laplacian allocates 0 GPU objects.
    g_down_binds: Vec<wgpu::BindGroup>,
    clear_acc_binds: Vec<wgpu::BindGroup>,
    clear_coarsest_bind: wgpu::BindGroup,
    remap_binds: Vec<wgpu::BindGroup>,
    r_down_binds: Vec<wgpu::BindGroup>,
    /// `accum_binds[k][l]` for sample `k` and level `l`.
    accum_binds: Vec<Vec<wgpu::BindGroup>>,
    collapse_binds: Vec<wgpu::BindGroup>,
}

struct LoadedImage {
    width: u32,
    height: u32,
    orientation: u16,
    mip_levels: u32,
    source: wgpu::Texture,
    source_all: wgpu::TextureView,
    guided: GuidedResources,
    llap: LaplacianResources,
    moments_cache: Option<([u32; 3], MomentsQuality)>,
    guided_cache: Option<([u32; 6], MomentsQuality)>,
    llap_cache: Option<([u32; 4], MomentsQuality)>,
    view_binds: Vec<(wgpu::TextureFormat, wgpu::BindGroup)>,
}

/// Production GPU develop engine for live editing, histograms, and tiled export.
pub struct DevelopEngine {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipes: DevelopPipelines,
    uniforms_buf: wgpu::Buffer,
    view_pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    active: Option<LoadedImage>,
    hist_buf: wgpu::Buffer,
    hist_read: wgpu::Buffer,
}

impl DevelopEngine {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let pipes = DevelopPipelines::new(&device);
        let uniforms_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop uniforms"),
            size: std::mem::size_of::<DevelopUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let hist_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop histogram"),
            size: 1024 * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let hist_read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop histogram readback"),
            size: 1024 * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            device,
            queue,
            pipes,
            uniforms_buf,
            view_pipelines: Vec::new(),
            active: None,
            hist_buf,
            hist_read,
        }
    }

    pub fn has_image(&self) -> bool {
        self.active.is_some()
    }

    pub fn image_size(&self) -> Option<(u32, u32)> {
        self.active.as_ref().map(|a| (a.width, a.height))
    }

    pub fn oriented_size(&self) -> Option<(u32, u32)> {
        self.active.as_ref().map(|a| {
            if matches!(a.orientation, 5..=8) { (a.height, a.width) } else { (a.width, a.height) }
        })
    }

    pub fn proxy_size(&self) -> Option<(u32, u32)> {
        self.active.as_ref().map(|a| a.guided.proxy_size)
    }

    pub fn clear_image(&mut self) {
        self.active = None;
    }

    /// Uploads a scene-linear `Rgba32Float` image into `Rgba16Float` with GPU mips.
    pub fn load_rgba_f32(&mut self, width: u32, height: u32, pixels: &[[f32; 4]], orientation: u16) {
        assert_eq!(pixels.len(), width as usize * height as usize);
        let mut f16_data = Vec::with_capacity(pixels.len() * 4);
        for p in pixels {
            f16_data.push(f32_to_f16(p[0]));
            f16_data.push(f32_to_f16(p[1]));
            f16_data.push(f32_to_f16(p[2]));
            f16_data.push(f32_to_f16(p[3]));
        }
        self.load_rgba16f_bytes(width, height, bytemuck::cast_slice(&f16_data), orientation);
    }

    /// Uploads an 8-bit sRGB RGBA image (decoded preview / JPEG) into linear `Rgba16Float` with mips.
    pub fn load_rgba8_srgb(&mut self, width: u32, height: u32, rgba: &[u8], orientation: u16) {
        assert_eq!(rgba.len(), width as usize * height as usize * 4);
        let mut f16_data = Vec::with_capacity(width as usize * height as usize * 4);
        for px in rgba.as_chunks::<4>().0 {
            f16_data.push(f32_to_f16(srgb_to_linear(f32::from(px[0]) / 255.0)));
            f16_data.push(f32_to_f16(srgb_to_linear(f32::from(px[1]) / 255.0)));
            f16_data.push(f32_to_f16(srgb_to_linear(f32::from(px[2]) / 255.0)));
            f16_data.push(f32_to_f16(f32::from(px[3]) / 255.0));
        }
        self.load_rgba16f_bytes(width, height, bytemuck::cast_slice(&f16_data), orientation);
    }

    /// Zero-CPU-copy load from an existing GPU `Rgba16Float` texture (e.g. `mirume-raw` output).
    pub fn load_from_rgba16f_texture(
        &mut self,
        src_tex: &wgpu::Texture,
        width: u32,
        height: u32,
        orientation: u16,
    ) {
        let mut loaded = self.alloc_image(width, height, orientation);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop copy+mips"),
        });
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: src_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &loaded.source,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.encode_mips(&mut enc, &loaded);
        self.queue.submit([enc.finish()]);
        loaded.moments_cache = None;
        loaded.guided_cache = None;
        loaded.llap_cache = None;
        self.active = Some(loaded);
    }

    /// Generates the synthetic scene-linear target directly on the GPU (supports 100 MP).
    pub fn load_synthetic_debug(&mut self, width: u32, height: u32) {
        let loaded = self.alloc_image(width, height, 1);
        let mip0 = loaded.source.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let bg = bind(
            &self.device,
            &self.pipes.debug.get_bind_group_layout(0),
            &[(0, wgpu::BindingResource::TextureView(&mip0))],
        );
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop synthetic"),
        });
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipes.debug);
            pass.set_bind_group(0, &bg, &[]);
            let (gx, gy) = groups(width, height);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        self.encode_mips(&mut enc, &loaded);
        self.queue.submit([enc.finish()]);
        self.active = Some(loaded);
    }

    fn load_rgba16f_bytes(&mut self, width: u32, height: u32, bytes: &[u8], orientation: u16) {
        let loaded = self.alloc_image(width, height, orientation);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &loaded.source,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 8),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop mips"),
        });
        self.encode_mips(&mut enc, &loaded);
        self.queue.submit([enc.finish()]);
        self.active = Some(loaded);
    }

    fn alloc_image(&self, width: u32, height: u32, orientation: u16) -> LoadedImage {
        let mip_levels = mip_level_count(width, height);
        let proxy_level = choose_proxy_level(width, height).min(mip_levels - 1);
        let source = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("develop source"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: mip_levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let source_all = view_of(&source);
        let guided = self.build_guided(&source, width, height, proxy_level, mip_levels);
        let llap = self.build_laplacian(&guided.textures[3], guided.proxy_size);
        LoadedImage {
            width,
            height,
            orientation: orientation.clamp(1, 8),
            mip_levels,
            source,
            source_all,
            guided,
            llap,
            moments_cache: None,
            guided_cache: None,
            llap_cache: None,
            view_binds: Vec::new(),
        }
    }

    fn build_guided(
        &self,
        source: &wgpu::Texture,
        width: u32,
        height: u32,
        proxy_level: u32,
        mip_levels: u32,
    ) -> GuidedResources {
        let proxy_size = mip_size(width, height, proxy_level);
        let textures = [
            storage_tex(&self.device, "guided 0", proxy_size, wgpu::TextureFormat::Rgba32Float, wgpu::TextureUsages::empty()),
            storage_tex(&self.device, "guided 1", proxy_size, wgpu::TextureFormat::Rgba32Float, wgpu::TextureUsages::empty()),
            storage_tex(&self.device, "guided ab", proxy_size, wgpu::TextureFormat::Rgba32Float, wgpu::TextureUsages::COPY_SRC),
            storage_tex(&self.device, "guided moments", proxy_size, wgpu::TextureFormat::Rgba32Float, wgpu::TextureUsages::empty()),
        ];
        let views: Vec<wgpu::TextureView> = textures.iter().map(view_of).collect();
        let uniform = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("guided uniform"),
            size: std::mem::size_of::<GuidedUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let make_moments = |src_mip: u32| -> MomentsPass {
            let input = source.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: src_mip,
                mip_level_count: Some(1),
                ..Default::default()
            });
            if proxy_level > 2 && src_mip < 2 {
                let stage_size = mip_size(width, height, 2);
                let stage_tex = storage_tex(
                    &self.device,
                    "moments stage",
                    stage_size,
                    wgpu::TextureFormat::Rgba32Float,
                    wgpu::TextureUsages::empty(),
                );
                let stage_view = view_of(&stage_tex);
                let prep = bind(
                    &self.device,
                    &self.pipes.guided_prep_full.get_bind_group_layout(0),
                    &[
                        (0, uniform.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&input)),
                        (2, wgpu::BindingResource::TextureView(&stage_view)),
                    ],
                );
                let reduce = bind(
                    &self.device,
                    &self.pipes.guided_reduce.get_bind_group_layout(0),
                    &[
                        (1, wgpu::BindingResource::TextureView(&stage_view)),
                        (2, wgpu::BindingResource::TextureView(&views[3])),
                    ],
                );
                MomentsPass::TwoStage { stage_size, _stage_tex: stage_tex, prep, reduce }
            } else if proxy_level == 0 {
                let b = bind(
                    &self.device,
                    &self.pipes.guided_prep.get_bind_group_layout(0),
                    &[
                        (0, uniform.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&input)),
                        (2, wgpu::BindingResource::TextureView(&views[3])),
                    ],
                );
                MomentsPass::Direct { pipe_full: false, bind: b }
            } else {
                let b = bind(
                    &self.device,
                    &self.pipes.guided_prep_full.get_bind_group_layout(0),
                    &[
                        (0, uniform.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&input)),
                        (2, wgpu::BindingResource::TextureView(&views[3])),
                    ],
                );
                MomentsPass::Direct { pipe_full: true, bind: b }
            }
        };

        let moments_full = make_moments(0);
        let drag_mip = if proxy_level >= 1 && mip_levels > 1 { 1 } else { 0 };
        let moments_drag = make_moments(drag_mip);

        let steps = [
            bind(
                &self.device,
                &self.pipes.guided_box_h.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[3])),
                    (2, wgpu::BindingResource::TextureView(&views[1])),
                ],
            ),
            bind(
                &self.device,
                &self.pipes.guided_box_v.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[1])),
                    (2, wgpu::BindingResource::TextureView(&views[2])),
                ],
            ),
            bind(
                &self.device,
                &self.pipes.guided_coef.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[2])),
                    (2, wgpu::BindingResource::TextureView(&views[0])),
                ],
            ),
            bind(
                &self.device,
                &self.pipes.guided_box_h.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[0])),
                    (2, wgpu::BindingResource::TextureView(&views[1])),
                ],
            ),
            bind(
                &self.device,
                &self.pipes.guided_box_v.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[1])),
                    (2, wgpu::BindingResource::TextureView(&views[2])),
                ],
            ),
        ];

        GuidedResources { proxy_size, proxy_level, textures, uniform, moments_full, moments_drag, steps }
    }

    fn build_laplacian(&self, moments_tex: &wgpu::Texture, proxy_size: (u32, u32)) -> LaplacianResources {
        let n_levels = llap_levels(proxy_size.0, proxy_size.1);
        let mut sizes = Vec::with_capacity(n_levels);
        let (mut w, mut h) = proxy_size;
        for _ in 0..n_levels {
            sizes.push((w, h));
            w = (w >> 1).max(1);
            h = (h >> 1).max(1);
        }

        let k_uniforms = std::array::from_fn(|k| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("llap k={k}")),
                size: std::mem::size_of::<LaplacianUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });

        let make_pyr = |name: &str| -> Vec<wgpu::Texture> {
            sizes
                .iter()
                .enumerate()
                .map(|(l, &sz)| {
                    storage_tex(
                        &self.device,
                        &format!("{name} {l}"),
                        sz,
                        wgpu::TextureFormat::Rgba32Float,
                        wgpu::TextureUsages::empty(),
                    )
                })
                .collect()
        };

        // g_pyr[0] is moments_tex itself (channel .x = mean_I), so we only allocate levels 1..n_levels!
        let g_pyr: Vec<wgpu::Texture> = sizes
            .iter()
            .skip(1)
            .enumerate()
            .map(|(i, &sz)| {
                storage_tex(
                    &self.device,
                    &format!("llap g {}", i + 1),
                    sz,
                    wgpu::TextureFormat::Rgba32Float,
                    wgpu::TextureUsages::empty(),
                )
            })
            .collect();
        let r_pyr = make_pyr("llap r");
        let acc_a = make_pyr("llap acc_a");
        let acc_b = make_pyr("llap acc_b");
        let collapse_pyr = make_pyr("llap collapse");

        let moments_v = view_of(moments_tex);
        let g_views: Vec<wgpu::TextureView> =
            std::iter::once(moments_v).chain(g_pyr.iter().map(view_of)).collect();
        let r_views: Vec<wgpu::TextureView> = r_pyr.iter().map(view_of).collect();
        let acc_a_views: Vec<wgpu::TextureView> = acc_a.iter().map(view_of).collect();
        let acc_b_views: Vec<wgpu::TextureView> = acc_b.iter().map(view_of).collect();
        let col_views: Vec<wgpu::TextureView> = collapse_pyr.iter().map(view_of).collect();

        let g_down_binds: Vec<wgpu::BindGroup> = (0..n_levels.saturating_sub(1))
            .map(|l| {
                bind(
                    &self.device,
                    &self.pipes.llap_down.get_bind_group_layout(0),
                    &[
                        (1, wgpu::BindingResource::TextureView(&g_views[l])),
                        (4, wgpu::BindingResource::TextureView(&g_views[l + 1])),
                    ],
                )
            })
            .collect();

        let clear_acc_binds: Vec<wgpu::BindGroup> = (0..n_levels.saturating_sub(1))
            .map(|l| {
                bind(
                    &self.device,
                    &self.pipes.llap_clear.get_bind_group_layout(0),
                    &[(4, wgpu::BindingResource::TextureView(&acc_a_views[l]))],
                )
            })
            .collect();

        let clear_coarsest_bind = bind(
            &self.device,
            &self.pipes.llap_clear.get_bind_group_layout(0),
            &[(4, wgpu::BindingResource::TextureView(&col_views[n_levels - 1]))],
        );

        let remap_binds: Vec<wgpu::BindGroup> = (0..LLAP_SAMPLES)
            .map(|k| {
                bind(
                    &self.device,
                    &self.pipes.llap_remap.get_bind_group_layout(0),
                    &[
                        (0, k_uniforms[k].as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&g_views[0])),
                        (4, wgpu::BindingResource::TextureView(&r_views[0])),
                    ],
                )
            })
            .collect();

        let r_down_binds: Vec<wgpu::BindGroup> = (0..n_levels.saturating_sub(1))
            .map(|l| {
                bind(
                    &self.device,
                    &self.pipes.llap_down.get_bind_group_layout(0),
                    &[
                        (1, wgpu::BindingResource::TextureView(&r_views[l])),
                        (4, wgpu::BindingResource::TextureView(&r_views[l + 1])),
                    ],
                )
            })
            .collect();

        let mut accum_binds = Vec::with_capacity(LLAP_SAMPLES);
        for (k, k_buf) in k_uniforms.iter().enumerate() {
            let mut per_level = Vec::with_capacity(n_levels.saturating_sub(1));
            for l in 0..n_levels.saturating_sub(1) {
                let (prev_v, dst_v) = if k % 2 == 0 {
                    (&acc_a_views[l], &acc_b_views[l])
                } else {
                    (&acc_b_views[l], &acc_a_views[l])
                };
                per_level.push(bind(
                    &self.device,
                    &self.pipes.llap_accum.get_bind_group_layout(0),
                    &[
                        (0, k_buf.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&g_views[l])),
                        (2, wgpu::BindingResource::TextureView(&r_views[l])),
                        (3, wgpu::BindingResource::TextureView(&r_views[l + 1])),
                        (4, wgpu::BindingResource::TextureView(dst_v)),
                        (5, wgpu::BindingResource::TextureView(prev_v)),
                    ],
                ));
            }
            accum_binds.push(per_level);
        }

        // After LLAP_SAMPLES = 9 (k = 0..8, last k = 8 is even), final accumulated bands are in acc_b!
        let final_acc_views = if LLAP_SAMPLES % 2 == 1 { &acc_b_views } else { &acc_a_views };
        let collapse_binds: Vec<wgpu::BindGroup> = (0..n_levels.saturating_sub(1))
            .map(|l| {
                bind(
                    &self.device,
                    &self.pipes.llap_collapse.get_bind_group_layout(0),
                    &[
                        (1, wgpu::BindingResource::TextureView(&final_acc_views[l])),
                        (2, wgpu::BindingResource::TextureView(&col_views[l + 1])),
                        (4, wgpu::BindingResource::TextureView(&col_views[l])),
                    ],
                )
            })
            .collect();

        LaplacianResources {
            n_levels,
            sizes,
            k_uniforms,
            _g_pyr: g_pyr,
            _r_pyr: r_pyr,
            _acc_a: acc_a,
            _acc_b: acc_b,
            collapse_pyr,
            g_down_binds,
            clear_acc_binds,
            clear_coarsest_bind,
            remap_binds,
            r_down_binds,
            accum_binds,
            collapse_binds,
        }
    }

    fn encode_mips(&self, enc: &mut wgpu::CommandEncoder, loaded: &LoadedImage) {
        if loaded.mip_levels <= 1 {
            return;
        }
        let views: Vec<wgpu::TextureView> = (0..loaded.mip_levels)
            .map(|l| {
                loaded.source.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: l,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop mips"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.mip);
        for l in 1..loaded.mip_levels {
            let bg = bind(
                &self.device,
                &self.pipes.mip.get_bind_group_layout(0),
                &[
                    (0, wgpu::BindingResource::TextureView(&views[l as usize - 1])),
                    (1, wgpu::BindingResource::TextureView(&views[l as usize])),
                ],
            );
            pass.set_bind_group(0, &bg, &[]);
            let (w, h) = mip_size(loaded.width, loaded.height, l);
            let (gx, gy) = groups(w, h);
            pass.dispatch_workgroups(gx, gy, 1);
        }
    }

    fn ensure_view_pipeline(&mut self, format: wgpu::TextureFormat) -> usize {
        if let Some(idx) = self.view_pipelines.iter().position(|(f, _)| *f == format) {
            return idx;
        }
        let pipe = self.pipes.make_view_pipeline(&self.device, format);
        self.view_pipelines.push((format, pipe));
        self.view_pipelines.len() - 1
    }

    /// Updates cached compute stages (moments, guided filter, Local Laplacian) as
    /// needed for `plan` and `quality`.
    fn update_stages(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        plan: &DevelopPlan,
        requested_quality: MomentsQuality,
    ) -> PrepareStats {
        let Some(loaded) = self.active.as_mut() else {
            return PrepareStats::default();
        };
        let m_key = plan.moments_key();
        // Never downgrade an already-exact Full moments cache to Drag for the same WB.
        let effective_quality = match loaded.moments_cache {
            Some((cached_k, MomentsQuality::Full)) if cached_k == m_key => MomentsQuality::Full,
            _ => requested_quality,
        };
        let need_moments = match loaded.moments_cache {
            Some((k, q)) => k != m_key || (effective_quality == MomentsQuality::Full && q != MomentsQuality::Full),
            None => true,
        };

        let g_key = plan.guided_key();
        let need_guided = need_moments
            || match loaded.guided_cache {
                Some((k, q)) => k != g_key || q != effective_quality,
                None => true,
            };

        let l_key = plan.llap_key();
        let need_llap = plan.llap_active
            && (need_moments
                || match loaded.llap_cache {
                    Some((k, q)) => k != l_key || q != effective_quality,
                    None => true,
                });

        let (pw, ph) = loaded.guided.proxy_size;
        let (gx, gy) = groups(pw, ph);

        if need_moments || need_guided {
            let scale = pw as f32 / loaded.width as f32;
            let gu = GuidedUniforms {
                wb: [plan.wb[0], plan.wb[1], plan.wb[2], 0.0],
                cfg: [
                    (plan.guided_radius * scale).round().max(1.0),
                    plan.guided_eps,
                    if plan.plain_blur { 1.0 } else { 0.0 },
                    (1u32 << loaded.guided.proxy_level) as f32,
                ],
            };
            self.queue.write_buffer(&loaded.guided.uniform, 0, bytemuck::bytes_of(&gu));
        }

        if need_moments {
            let mp = match effective_quality {
                MomentsQuality::Full => &loaded.guided.moments_full,
                MomentsQuality::Drag => &loaded.guided.moments_drag,
            };
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("develop moments"),
                timestamp_writes: None,
            });
            match mp {
                MomentsPass::Direct { pipe_full, bind } => {
                    pass.set_pipeline(if *pipe_full { &self.pipes.guided_prep_full } else { &self.pipes.guided_prep });
                    pass.set_bind_group(0, bind, &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                MomentsPass::TwoStage { stage_size, prep, reduce, .. } => {
                    let (sx, sy) = groups(stage_size.0, stage_size.1);
                    pass.set_pipeline(&self.pipes.guided_prep_full);
                    pass.set_bind_group(0, prep, &[]);
                    pass.dispatch_workgroups(sx, sy, 1);
                    pass.set_pipeline(&self.pipes.guided_reduce);
                    pass.set_bind_group(0, reduce, &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
            }
            loaded.moments_cache = Some((m_key, effective_quality));
        }

        if need_guided {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("develop guided"),
                timestamp_writes: None,
            });
            // box_h -> box_v -> coef -> box_h -> box_v
            let pipes = [
                &self.pipes.guided_box_h,
                &self.pipes.guided_box_v,
                &self.pipes.guided_coef,
                &self.pipes.guided_box_h,
                &self.pipes.guided_box_v,
            ];
            for (step, pipe) in pipes.iter().enumerate() {
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &loaded.guided.steps[step], &[]);
                match step {
                    0 | 3 => pass.dispatch_workgroups(pw.div_ceil(256), ph, 1),
                    1 | 4 => pass.dispatch_workgroups(ph.div_ceil(256), pw, 1),
                    _ => pass.dispatch_workgroups(gx, gy, 1),
                }
            }
            loaded.guided_cache = Some((g_key, effective_quality));
        }

        if need_llap {
            let ll = &loaded.llap;
            if ll.n_levels >= 2 {
                let step = (LLAP_MAX_LOG - LLAP_MIN_LOG) / (LLAP_SAMPLES - 1) as f32;
                for (k, k_buf) in ll.k_uniforms.iter().enumerate() {
                    let lu = LaplacianUniforms {
                        p0: [LLAP_MIN_LOG + k as f32 * step, plan.llap_sigma_r, LLAP_MIN_LOG, LLAP_MAX_LOG],
                        p1: [k as f32, LLAP_SAMPLES as f32, 0.0, 0.0],
                    };
                    self.queue.write_buffer(k_buf, 0, bytemuck::bytes_of(&lu));
                }
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop local laplacian"),
                    timestamp_writes: None,
                });
                // 1. Gaussian pyramid of input proxy log2 luminance.
                pass.set_pipeline(&self.pipes.llap_down);
                for (l, b) in ll.g_down_binds.iter().enumerate() {
                    let (dw, dh) = ll.sizes[l + 1];
                    let (dgx, dgy) = groups(dw, dh);
                    pass.set_bind_group(0, b, &[]);
                    pass.dispatch_workgroups(dgx, dgy, 1);
                }
                // 2. Clear accumulators and coarsest collapse level.
                pass.set_pipeline(&self.pipes.llap_clear);
                for (l, b) in ll.clear_acc_binds.iter().enumerate() {
                    let (lw, lh) = ll.sizes[l];
                    let (lgx, lgy) = groups(lw, lh);
                    pass.set_bind_group(0, b, &[]);
                    pass.dispatch_workgroups(lgx, lgy, 1);
                }
                {
                    let (cw, ch) = ll.sizes[ll.n_levels - 1];
                    let (cgx, cgy) = groups(cw, ch);
                    pass.set_bind_group(0, &ll.clear_coarsest_bind, &[]);
                    pass.dispatch_workgroups(cgx, cgy, 1);
                }
                // 3. Remap and accumulate for each reference intensity g_k.
                for k in 0..LLAP_SAMPLES {
                    pass.set_pipeline(&self.pipes.llap_remap);
                    pass.set_bind_group(0, &ll.remap_binds[k], &[]);
                    pass.dispatch_workgroups(gx, gy, 1);

                    pass.set_pipeline(&self.pipes.llap_down);
                    for (l, b) in ll.r_down_binds.iter().enumerate() {
                        let (dw, dh) = ll.sizes[l + 1];
                        let (dgx, dgy) = groups(dw, dh);
                        pass.set_bind_group(0, b, &[]);
                        pass.dispatch_workgroups(dgx, dgy, 1);
                    }

                    pass.set_pipeline(&self.pipes.llap_accum);
                    for (l, b) in ll.accum_binds[k].iter().enumerate() {
                        let (lw, lh) = ll.sizes[l];
                        let (lgx, lgy) = groups(lw, lh);
                        pass.set_bind_group(0, b, &[]);
                        pass.dispatch_workgroups(lgx, lgy, 1);
                    }
                }
                // 4. Collapse from coarsest detail level down to level 0.
                pass.set_pipeline(&self.pipes.llap_collapse);
                for l in (0..ll.n_levels - 1).rev() {
                    let (lw, lh) = ll.sizes[l];
                    let (lgx, lgy) = groups(lw, lh);
                    pass.set_bind_group(0, &ll.collapse_binds[l], &[]);
                    pass.dispatch_workgroups(lgx, lgy, 1);
                }
            }
            loaded.llap_cache = Some((l_key, effective_quality));
        }

        PrepareStats {
            rebuilt_moments: need_moments,
            rebuilt_guided: need_guided,
            rebuilt_llap: need_llap,
            moments_quality: effective_quality,
        }
    }

    /// Prepares GPU compute stages and uniforms for rendering the active image into
    /// a `format` render pass of `viewport_px`. Submits any needed compute passes.
    pub fn prepare_view(
        &mut self,
        format: wgpu::TextureFormat,
        viewport_px: (u32, u32),
        view: DevelopView,
        recipe: &EditRecipe,
        quality: MomentsQuality,
    ) -> PrepareStats {
        let Some(_) = self.active else {
            return PrepareStats::default();
        };
        let plan = DevelopPlan::from_recipe(recipe);
        let pipe_idx = self.ensure_view_pipeline(format);

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop prepare"),
        });
        let stats = self.update_stages(&mut enc, &plan, quality);
        if stats.rebuilt_moments || stats.rebuilt_guided || stats.rebuilt_llap {
            self.queue.submit([enc.finish()]);
        }

        let loaded = self.active.as_mut().expect("active checked");
        let (vw, vh) = (viewport_px.0.max(1) as f32, viewport_px.1.max(1) as f32);
        let (dw, dh) = if matches!(loaded.orientation, 5..=8) {
            (loaded.height as f32, loaded.width as f32)
        } else {
            (loaded.width as f32, loaded.height as f32)
        };
        let (origin, scale, actual) = match view {
            DevelopView::Fit => {
                let scale = (dw / vw).max(dh / vh);
                let ox = -(vw * scale - dw) * 0.5;
                let oy = -(vh * scale - dh) * 0.5;
                ([ox, oy], scale, false)
            }
            DevelopView::Rect { rect, actual_pixels } => {
                let rw = rect[2].max(1e-3);
                let scale = dw / rw;
                let ox = -rect[0] * scale;
                let oy = -rect[1] * scale;
                ([ox, oy], scale, actual_pixels)
            }
        };
        let max_lod = (loaded.mip_levels.saturating_sub(1)) as f32;
        let lod = scale.log2().clamp(0.0, max_lod);

        let mut u = plan.uniforms;
        u.sizes = [
            loaded.width as f32,
            loaded.height as f32,
            loaded.guided.proxy_size.0 as f32,
            loaded.guided.proxy_size.1 as f32,
        ];
        u.view = [origin[0], origin[1], scale, lod];
        u.dest = [vw, vh, if actual { 1.0 } else { 0.0 }, f32::from(loaded.orientation)];
        self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

        if !loaded.view_binds.iter().any(|(f, _)| *f == format) {
            let ab_v = view_of(&loaded.guided.textures[2]);
            let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
            let bg = bind(
                &self.device,
                &self.view_pipelines[pipe_idx].1.get_bind_group_layout(0),
                &[
                    (0, self.uniforms_buf.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                    (2, wgpu::BindingResource::Sampler(&self.pipes.sampler)),
                    (3, wgpu::BindingResource::TextureView(&ab_v)),
                    (4, wgpu::BindingResource::TextureView(&llap_v)),
                ],
            );
            loaded.view_binds.push((format, bg));
        }

        stats
    }

    /// Draws the prepared developed image into the active render pass (0.2–0.4 ms GPU).
    pub fn draw_view(&self, pass: &mut wgpu::RenderPass<'_>, format: wgpu::TextureFormat) {
        let Some(loaded) = &self.active else { return };
        let Some((_, pipe)) = self.view_pipelines.iter().find(|(f, _)| *f == format) else { return };
        let Some((_, bg)) = loaded.view_binds.iter().find(|(f, _)| *f == format) else { return };
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Computes a 256-bin R/G/B/Luma histogram on the GPU over the proxy level
    /// (workgroup-privatised atomics; reads back only 4 KiB).
    pub fn compute_histogram(&mut self, recipe: &EditRecipe) -> Option<Histogram> {
        let _ = self.active.as_ref()?;
        let plan = DevelopPlan::from_recipe(recipe);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop histogram"),
        });
        self.update_stages(&mut enc, &plan, MomentsQuality::Full);
        enc.clear_buffer(&self.hist_buf, 0, None);

        let loaded = self.active.as_ref().expect("active checked");
        let (pw, ph) = loaded.guided.proxy_size;
        let mut u = plan.uniforms;
        u.sizes = [loaded.width as f32, loaded.height as f32, pw as f32, ph as f32];
        self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

        let proxy_v = loaded.source.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: loaded.guided.proxy_level,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let ab_v = view_of(&loaded.guided.textures[2]);
        let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
        let bg = bind(
            &self.device,
            &self.pipes.histogram.get_bind_group_layout(0),
            &[
                (0, self.uniforms_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&proxy_v)),
                (2, wgpu::BindingResource::TextureView(&ab_v)),
                (3, wgpu::BindingResource::TextureView(&llap_v)),
                (4, self.hist_buf.as_entire_binding()),
            ],
        );
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("develop histogram"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipes.histogram);
            pass.set_bind_group(0, &bg, &[]);
            let (gx, gy) = groups(pw, ph);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        enc.copy_buffer_to_buffer(&self.hist_buf, 0, &self.hist_read, 0, 1024 * 4);
        self.queue.submit([enc.finish()]);

        let slice = self.hist_read.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map hist"));
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        let data = slice.get_mapped_range().ok()?;
        let raw: &[u32] = bytemuck::cast_slice(&data);
        let mut h = Histogram::default();
        h.r.copy_from_slice(&raw[0..256]);
        h.g.copy_from_slice(&raw[256..512]);
        h.b.copy_from_slice(&raw[512..768]);
        h.luma.copy_from_slice(&raw[768..1024]);
        drop(data);
        self.hist_read.unmap();
        Some(h)
    }

    /// Full-resolution tiled GPU export into a copy-on-write 256² [`TileImage`].
    /// Always uses [`MomentsQuality::Full`].
    pub fn export_tiled(&mut self, recipe: &EditRecipe) -> Option<(TileImage, ExportStats)> {
        let (width, height) = self.image_size()?;
        let plan = DevelopPlan::from_recipe(recipe);
        let started = Instant::now();

        {
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop export prep"),
            });
            self.update_stages(&mut enc, &plan, MomentsQuality::Full);
            self.queue.submit([enc.finish()]);
        }

        let tile_tex = storage_tex(
            &self.device,
            "develop export tile",
            (TILE_SIZE, TILE_SIZE),
            wgpu::TextureFormat::Rgba32Float,
            wgpu::TextureUsages::COPY_SRC,
        );
        let row_bytes = TILE_SIZE * 16; // 256 * 16 = 4096 (exact multiple of 256)
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop tile readback"),
            size: u64::from(row_bytes) * u64::from(TILE_SIZE),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let loaded = self.active.as_ref().expect("active checked");
        let ab_v = view_of(&loaded.guided.textures[2]);
        let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
        let tile_v = view_of(&tile_tex);
        let bg = bind(
            &self.device,
            &self.pipes.export.get_bind_group_layout(0),
            &[
                (0, self.uniforms_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                (2, wgpu::BindingResource::TextureView(&ab_v)),
                (3, wgpu::BindingResource::TextureView(&llap_v)),
                (4, wgpu::BindingResource::TextureView(&tile_v)),
            ],
        );

        let mut out = TileImage::new(width, height);
        let mut tiles_done = 0u32;
        for ty in 0..out.tiles_y() {
            for tx in 0..out.tiles_x() {
                let r = out.tile_rect(tx, ty);
                let mut u = plan.uniforms;
                u.sizes = [
                    width as f32,
                    height as f32,
                    loaded.guided.proxy_size.0 as f32,
                    loaded.guided.proxy_size.1 as f32,
                ];
                u.view = [r.x as f32, r.y as f32, 1.0, 0.0];
                u.dest = [TILE_SIZE as f32, TILE_SIZE as f32, 1.0, 1.0];
                self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

                let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("develop export tile"),
                });
                {
                    let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("develop export tile"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&self.pipes.export);
                    pass.set_bind_group(0, &bg, &[]);
                    let (gx, gy) = groups(r.width, r.height);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tile_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &readback,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(row_bytes),
                            rows_per_image: Some(TILE_SIZE),
                        },
                    },
                    wgpu::Extent3d { width: TILE_SIZE, height: r.height, depth_or_array_layers: 1 },
                );
                self.queue.submit([enc.finish()]);

                let slice = readback.slice(0..u64::from(row_bytes) * u64::from(r.height));
                slice.map_async(wgpu::MapMode::Read, |res| res.expect("map tile"));
                let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
                let mapped = slice.get_mapped_range().ok()?;
                let floats: &[[f32; 4]] = bytemuck::cast_slice(&mapped);
                let mut pixels = Vec::with_capacity(r.width as usize * r.height as usize);
                for ly in 0..r.height {
                    let start = ly as usize * TILE_SIZE as usize;
                    pixels.extend_from_slice(&floats[start..start + r.width as usize]);
                }
                drop(mapped);
                readback.unmap();

                out.replace_tile(tx, ty, std::sync::Arc::new(RgbaTile { width: r.width, height: r.height, pixels }));
                tiles_done += 1;
            }
        }

        Some((out, ExportStats { tiles: tiles_done, tile_size: TILE_SIZE, wall_ms: started.elapsed().as_secs_f64() * 1000.0 }))
    }

    /// Runs a GPU-only tiled apply over the whole image with `tile_size × tile_size`
    /// tiles (e.g. 2048² for throughput benchmarks without readback overhead).
    pub fn benchmark_tiled_apply(&mut self, recipe: &EditRecipe, tile_size: u32) -> Option<ExportStats> {
        let (width, height) = self.image_size()?;
        let plan = DevelopPlan::from_recipe(recipe);
        {
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.update_stages(&mut enc, &plan, MomentsQuality::Full);
            self.queue.submit([enc.finish()]);
            let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        }
        let tile_tex = storage_tex(
            &self.device,
            "develop bench tile",
            (tile_size, tile_size),
            wgpu::TextureFormat::Rgba32Float,
            wgpu::TextureUsages::empty(),
        );
        let loaded = self.active.as_ref().expect("active checked");
        let ab_v = view_of(&loaded.guided.textures[2]);
        let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
        let tile_v = view_of(&tile_tex);
        let bg = bind(
            &self.device,
            &self.pipes.export.get_bind_group_layout(0),
            &[
                (0, self.uniforms_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                (2, wgpu::BindingResource::TextureView(&ab_v)),
                (3, wgpu::BindingResource::TextureView(&llap_v)),
                (4, wgpu::BindingResource::TextureView(&tile_v)),
            ],
        );

        let started = Instant::now();
        let mut tiles = 0u32;
        for ty in 0..height.div_ceil(tile_size) {
            for tx in 0..width.div_ceil(tile_size) {
                let mut u = plan.uniforms;
                u.sizes = [
                    width as f32,
                    height as f32,
                    loaded.guided.proxy_size.0 as f32,
                    loaded.guided.proxy_size.1 as f32,
                ];
                u.view = [(tx * tile_size) as f32, (ty * tile_size) as f32, 1.0, 0.0];
                u.dest = [tile_size as f32, tile_size as f32, 1.0, 1.0];
                self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

                let mut enc = self.device.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&self.pipes.export);
                    pass.set_bind_group(0, &bg, &[]);
                    let (gx, gy) = groups(tile_size, tile_size);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                self.queue.submit([enc.finish()]);
                tiles += 1;
            }
        }
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        Some(ExportStats { tiles, tile_size, wall_ms: started.elapsed().as_secs_f64() * 1000.0 })
    }

    /// Renders one frame offscreen into `Rgba16Float` and waits for the GPU to finish
    /// (used for live drag latency benchmarks and offscreen verification).
    pub fn render_offscreen_rgba16f(
        &mut self,
        size: (u32, u32),
        view: DevelopView,
        recipe: &EditRecipe,
        quality: MomentsQuality,
    ) -> (PrepareStats, f64) {
        let started = Instant::now();
        let format = wgpu::TextureFormat::Rgba16Float;
        let stats = self.prepare_view(format, size, view, recipe, quality);
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("develop offscreen"),
            size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let tv = view_of(&tex);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("develop offscreen"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &tv,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            self.draw_view(&mut pass, format);
        }
        self.queue.submit([enc.finish()]);
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        (stats, started.elapsed().as_secs_f64() * 1000.0)
    }

    /// Renders into a caller-owned offscreen texture (avoids per-frame texture allocation in benchmarks).
    pub fn render_into_view(
        &mut self,
        target_view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        view: DevelopView,
        recipe: &EditRecipe,
        quality: MomentsQuality,
    ) -> PrepareStats {
        let stats = self.prepare_view(format, size, view, recipe, quality);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("develop render"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            self.draw_view(&mut pass, format);
        }
        self.queue.submit([enc.finish()]);
        stats
    }

    pub fn poll_wait(&self) {
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
    }
}

/// Converts IEEE-754 `f32` to `f16` bits (round-to-nearest-even, clamping overflow to max finite f16).
#[inline]
pub fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;

    if exp == 0xff {
        if mant != 0 {
            return sign | 0x7e00; // NaN
        }
        return sign | 0x7c00; // Inf
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7bff; // Clamp to 65504.0 (max finite f16)
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - half_exp);
        return sign | (((m + 0x1000) >> 13) as u16);
    }
    sign | ((half_exp as u16) << 10) | (((mant + 0x1000) >> 13) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate_wgsl(name: &str, src: &str) {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}:\n{}", e.emit_to_string(src)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    }

    #[test]
    fn all_develop_shaders_validate_with_naga() {
        validate_wgsl("mip", MIP_WGSL);
        validate_wgsl("debug", DEBUG_WGSL);
        validate_wgsl("guided", GUIDED_WGSL);
        validate_wgsl("laplacian", LAPLACIAN_WGSL);
        validate_wgsl("view", &format!("{COMMON_WGSL}\n{VIEW_WGSL}"));
        validate_wgsl("export", &format!("{COMMON_WGSL}\n{EXPORT_WGSL}"));
        validate_wgsl("histogram", &format!("{COMMON_WGSL}\n{HISTOGRAM_WGSL}"));
    }
}
