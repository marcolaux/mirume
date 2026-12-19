//! GPU RAW demosaic + colour + neutral highlight compute pipeline.
//!
//! Uses 2D textures (`R16Uint` sensor input -> `R32Float` WB-normalised
//! intermediate -> `Rgba16Float` unclipped scene-linear output). Large sensors
//! (`width > 2048 || height > 2048`) are tiled through reusable `2080 × 2080`
//! (`2048` interior + `16 px` sensor border halo) scratch textures (~26 MB peak
//! intermediate VRAM even on 100 MP sensors) writing directly into the single
//! full-size `Rgba16Float` output texture.

use bytemuck::{Pod, Zeroable};
use mirume_gpu::{wgpu, GpuContext};

use crate::highlights::{HEADROOM, HighlightGuide};
use crate::meta::{CfaPattern, HighlightMode, RawFrame, RawMeta, RawRenderParams};

pub(crate) const WGSL: &str = include_str!("demosaic.wgsl");

/// Interior tile dimension for tiled GPU demosaic (`2048 × 2048`).
pub const GPU_TILE_INTERIOR: u32 = 2048;
/// Sensor halo border on each side of a tiled demosaic patch (`16 px`).
pub const GPU_TILE_HALO: u32 = 16;
/// Reusable scratch texture extent (`2048 + 2 * 16 = 2080`).
pub const GPU_TILE_SCRATCH_DIM: u32 = GPU_TILE_INTERIOR + 2 * GPU_TILE_HALO;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuParams {
    dims: [u32; 4],
    mode: [u32; 4],
    tile_origin: [u32; 4],
    bayer: [u32; 4],
    black: [f32; 4],
    white: [f32; 4],
    wb_gain: [f32; 4],
    mat_r: [f32; 4],
    mat_g: [f32; 4],
    mat_b: [f32; 4],
    xtrans: [[u32; 4]; 9],
    clip: [f32; 4],
    guide: [u32; 4],
}

fn build_uniforms(
    meta: &RawMeta,
    params: &RawRenderParams,
    guide: &HighlightGuide,
    dims: [u32; 4],
    local_active: [u32; 2],
    tile_origin: [u32; 4],
) -> GpuParams {
    let (cfa_mode, bayer, xtrans) = match &meta.cfa {
        CfaPattern::Bayer(b) => (
            0u32,
            [u32::from(b[0]), u32::from(b[1]), u32::from(b[2]), u32::from(b[3])],
            [[0u32; 4]; 9],
        ),
        CfaPattern::XTrans(v) => {
            let mut xt = [[1u32; 4]; 9];
            for (i, &ch) in v.iter().take(36).enumerate() {
                xt[i >> 2][i & 3] = u32::from(ch);
            }
            (1u32, [0, 1, 1, 2], xt)
        }
        CfaPattern::Monochrome => (2u32, [1, 1, 1, 1], [[1u32; 4]; 9]),
        CfaPattern::LinearRgb => (3u32, [0, 1, 2, 1], [[1u32; 4]; 9]),
    };
    let hi_mode = match params.highlights {
        HighlightMode::Clip => 0u32,
        HighlightMode::NeutralReconstruct => 1u32,
        HighlightMode::Reconstruct => 2u32,
    };
    let base_ev = if meta.baseline_exposure_ev.is_finite()
        && (-20.0..=20.0).contains(&meta.baseline_exposure_ev)
    {
        meta.baseline_exposure_ev
    } else {
        0.0
    };
    let gain = (base_ev + params.exposure_ev).exp2();
    let m = meta.cam_to_srgb;
    GpuParams {
        dims,
        mode: [local_active[0], local_active[1], cfa_mode, hi_mode],
        tile_origin,
        bayer,
        black: meta.black_level,
        white: meta.white_level,
        wb_gain: [params.wb[0], params.wb[1], params.wb[2], gain],
        mat_r: [m[0][0], m[0][1], m[0][2], 0.0],
        mat_g: [m[1][0], m[1][1], m[1][2], 0.0],
        mat_b: [m[2][0], m[2][1], m[2][2], 0.0],
        xtrans,
        clip: [guide.clip[0], guide.clip[1], guide.clip[2], HEADROOM],
        guide: [guide.width, guide.height, guide.cell, u32::from(guide.any_clipped)],
    }
}

/// Reusable compute pipelines for rendering unpacked [`RawFrame`]s into
/// scene-linear `Rgba16Float` textures on the GPU.
pub struct RawGpuPipeline {
    norm_pipeline: wgpu::ComputePipeline,
    demosaic_pipeline: wgpu::ComputePipeline,
    norm_layout: wgpu::BindGroupLayout,
    demosaic_layout: wgpu::BindGroupLayout,
}

impl RawGpuPipeline {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("raw demosaic"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });
        let uniform_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let norm_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("raw norm layout"),
            entries: &[
                uniform_entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::R32Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });
        let demosaic_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("raw demosaic layout"),
            entries: &[
                uniform_entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba16Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let norm_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("raw norm pipeline layout"),
            bind_group_layouts: &[Some(&norm_layout)],
            immediate_size: 0,
        });
        let demosaic_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("raw demosaic pipeline layout"),
            bind_group_layouts: &[Some(&demosaic_layout)],
            immediate_size: 0,
        });

        let norm_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cs_normalize_wb"),
            layout: Some(&norm_pl),
            module: &shader,
            entry_point: Some("cs_normalize_wb"),
            compilation_options: Default::default(),
            cache: None,
        });
        let demosaic_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cs_demosaic_color"),
            layout: Some(&demosaic_pl),
            module: &shader,
            entry_point: Some("cs_demosaic_color"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { norm_pipeline, demosaic_pipeline, norm_layout, demosaic_layout }
    }

    /// Uploads `frame`, executes both compute passes (tiling through reusable
    /// `2080 × 2080` scratch textures whenever `width > 2048 || height > 2048`),
    /// and returns the resulting unclipped scene-linear `Rgba16Float` texture
    /// (`out_w × out_h`).
    pub fn render(
        &self,
        gpu: &GpuContext,
        frame: &RawFrame,
        params: &RawRenderParams,
    ) -> Result<wgpu::Texture, String> {
        self.render_with_device(&gpu.device, &gpu.queue, frame, params)
    }

    /// Device/queue entry point for renderers (such as `mirume-viewer`) that
    /// hold cloned `wgpu::Device` and `wgpu::Queue` handles directly.
    pub fn render_with_device(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &RawFrame,
        params: &RawRenderParams,
    ) -> Result<wgpu::Texture, String> {
        self.render_with_device_and_guide(device, queue, frame, params, None)
    }

    /// Same as [`Self::render_with_device`], accepting an optional precomputed
    /// [`HighlightGuide`] (computed off the render thread by `RawLoader`) so the
    /// 120 Hz render thread never scans 24–100 MP sensor buffers synchronously.
    pub fn render_with_device_and_guide(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &RawFrame,
        params: &RawRenderParams,
        precomputed_guide: Option<&HighlightGuide>,
    ) -> Result<wgpu::Texture, String> {
        let meta = &frame.meta;
        let spp = meta.cfa.samples_per_pixel();
        let pixel_count = (meta.width as usize)
            .checked_mul(meta.height as usize)
            .ok_or("raw dimensions overflow")?;
        let sample_count = pixel_count
            .checked_mul(spp)
            .ok_or("raw sample count overflow")?;
        if frame.pixels.len() < sample_count || pixel_count == 0 {
            return Err("raw pixel buffer shorter than width * height * samples_per_pixel".into());
        }
        let (out_w, out_h) = meta.output_size();
        let (ax, ay) = meta.active_origin();
        let max_dim = device.limits().max_texture_dimension_2d;
        if out_w > max_dim || out_h > max_dim {
            return Err(format!("output dimensions {out_w}×{out_h} exceed device limit {max_dim}"));
        }

        let spp_u32 = spp as u32;
        let full_tex_w = meta.width.saturating_mul(spp_u32);
        let needs_tiling = meta.width > GPU_TILE_INTERIOR
            || meta.height > GPU_TILE_INTERIOR
            || full_tex_w > GPU_TILE_SCRATCH_DIM;

        let out_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("raw linear output"),
            size: wgpu::Extent3d { width: out_w, height: out_h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let out_view = out_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("raw params"),
            size: std::mem::size_of::<GpuParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Highlight reconstruction: reuse a background-computed guide when supplied,
        // otherwise compute one whole-frame measurement on the CPU.
        let owned_guide;
        let guide: &HighlightGuide = if params.highlights == HighlightMode::Reconstruct {
            if let Some(g) = precomputed_guide {
                g
            } else {
                owned_guide = HighlightGuide::analyse(frame, params.wb);
                &owned_guide
            }
        } else {
            owned_guide = HighlightGuide::neutral(params.wb);
            &owned_guide
        };
        let guide_extent = wgpu::Extent3d { width: guide.width, height: guide.height, depth_or_array_layers: 1 };
        let guide_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("raw highlight guide"),
            size: guide_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &guide_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&guide.chroma),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(guide.width * 16),
                rows_per_image: Some(guide.height),
            },
            guide_extent,
        );
        let guide_view = guide_tex.create_view(&wgpu::TextureViewDescriptor::default());

        if !needs_tiling {
            // Fast untiled path: single upload, zero CPU staging copy.
            let uniforms = build_uniforms(
                meta,
                params,
                guide,
                [full_tex_w, meta.height, out_w, out_h],
                [ax, ay],
                [0, 0, 0, 0],
            );
            queue.write_buffer(&uniform_buf, 0, bytemuck::bytes_of(&uniforms));

            let raw_extent =
                wgpu::Extent3d { width: full_tex_w, height: meta.height, depth_or_array_layers: 1 };
            let raw_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("raw cfa u16"),
                size: raw_extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R16Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &raw_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&frame.pixels[..sample_count]),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(full_tex_w * 2),
                    rows_per_image: Some(meta.height),
                },
                raw_extent,
            );
            let raw_view = raw_tex.create_view(&wgpu::TextureViewDescriptor::default());

            let norm_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("raw cfa norm"),
                size: raw_extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let norm_view = norm_tex.create_view(&wgpu::TextureViewDescriptor::default());

            let norm_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("raw norm bind"),
                layout: &self.norm_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&raw_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&norm_view),
                    },
                ],
            });
            let demosaic_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("raw demosaic bind"),
                layout: &self.demosaic_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&norm_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&out_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&guide_view),
                    },
                ],
            });

            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("raw demosaic"),
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("raw norm"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.norm_pipeline);
                pass.set_bind_group(0, &norm_bind, &[]);
                pass.dispatch_workgroups(full_tex_w.div_ceil(16), meta.height.div_ceil(16), 1);
            }
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("raw demosaic"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.demosaic_pipeline);
                pass.set_bind_group(0, &demosaic_bind, &[]);
                pass.dispatch_workgroups(out_w.div_ceil(16), out_h.div_ceil(16), 1);
            }
            queue.submit([enc.finish()]);
            return Ok(out_tex);
        }

        // Tiled path: reuse a single `<= 2080 × 2080` R16Uint + R32Float scratch
        // texture pair (~26 MB VRAM) across all tiles, writing directly into `out_tex`.
        let halo = match meta.cfa {
            CfaPattern::Bayer(_) | CfaPattern::XTrans(_) => GPU_TILE_HALO,
            CfaPattern::Monochrome | CfaPattern::LinearRgb => 0,
        };
        let tile_step_x = if spp_u32 == 3 {
            GPU_TILE_SCRATCH_DIM / 3
        } else {
            GPU_TILE_INTERIOR
        };
        let tile_step_y = GPU_TILE_INTERIOR;

        let scratch_w = full_tex_w.min(GPU_TILE_SCRATCH_DIM);
        let scratch_h = meta.height.min(GPU_TILE_SCRATCH_DIM);
        let scratch_extent =
            wgpu::Extent3d { width: scratch_w, height: scratch_h, depth_or_array_layers: 1 };

        let raw_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("raw tile scratch u16"),
            size: scratch_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let raw_view = raw_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let norm_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("raw tile scratch norm"),
            size: scratch_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let norm_view = norm_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let norm_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("raw tile norm bind"),
            layout: &self.norm_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&raw_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&norm_view),
                },
            ],
        });
        let demosaic_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("raw tile demosaic bind"),
            layout: &self.demosaic_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&norm_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&out_view),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&guide_view),
                },
            ],
        });

        let mut tile_staging = Vec::<u16>::with_capacity(scratch_w as usize * scratch_h as usize);
        let row_stride = meta.width as usize * spp;

        let mut out_y0 = 0u32;
        while out_y0 < out_h {
            let tile_out_h = (out_h - out_y0).min(tile_step_y);
            let sensor_out_y0 = ay + out_y0;
            let src_y0 = sensor_out_y0.saturating_sub(halo);
            let src_y1 = (sensor_out_y0 + tile_out_h + halo).min(meta.height);
            let tile_raw_h = src_y1 - src_y0;
            let local_ay = sensor_out_y0 - src_y0;

            let mut out_x0 = 0u32;
            while out_x0 < out_w {
                let tile_out_w = (out_w - out_x0).min(tile_step_x);
                let sensor_out_x0 = ax + out_x0;
                let src_x0 = sensor_out_x0.saturating_sub(halo);
                let src_x1 = (sensor_out_x0 + tile_out_w + halo).min(meta.width);
                let tile_raw_w = src_x1 - src_x0;
                let tile_tex_w = tile_raw_w * spp_u32;
                let local_ax = sensor_out_x0 - src_x0;

                tile_staging.clear();
                let col_start = src_x0 as usize * spp;
                let row_len = tile_tex_w as usize;
                for r in 0..tile_raw_h as usize {
                    let start = (src_y0 as usize + r) * row_stride + col_start;
                    tile_staging.extend_from_slice(&frame.pixels[start..start + row_len]);
                }

                let uniforms = build_uniforms(
                    meta,
                    params,
                    guide,
                    [tile_tex_w, tile_raw_h, tile_out_w, tile_out_h],
                    [local_ax, local_ay],
                    [src_x0, src_y0, out_x0, out_y0],
                );
                queue.write_buffer(&uniform_buf, 0, bytemuck::bytes_of(&uniforms));
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &raw_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    bytemuck::cast_slice(&tile_staging),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(tile_tex_w * 2),
                        rows_per_image: Some(tile_raw_h),
                    },
                    wgpu::Extent3d {
                        width: tile_tex_w,
                        height: tile_raw_h,
                        depth_or_array_layers: 1,
                    },
                );

                let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("raw tile demosaic"),
                });
                {
                    let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("raw tile norm"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&self.norm_pipeline);
                    pass.set_bind_group(0, &norm_bind, &[]);
                    pass.dispatch_workgroups(tile_tex_w.div_ceil(16), tile_raw_h.div_ceil(16), 1);
                }
                {
                    let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("raw tile demosaic"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&self.demosaic_pipeline);
                    pass.set_bind_group(0, &demosaic_bind, &[]);
                    pass.dispatch_workgroups(tile_out_w.div_ceil(16), tile_out_h.div_ceil(16), 1);
                }
                queue.submit([enc.finish()]);

                out_x0 += tile_out_w;
            }
            out_y0 += tile_out_h;
        }

        Ok(out_tex)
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
