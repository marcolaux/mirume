//! WGSL shader sources, compute/render pipeline compilation, and texture/bind-group helpers.

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;

use super::DevelopEngine;
use crate::optics::OPTICS_WGSL;
use crate::pointwise::POINTWISE_WGSL;
use crate::spatial::SpatialGpuPass;

pub(crate) const COMMON_WGSL: &str = include_str!("../shaders/common.wgsl");
pub(crate) const MIP_WGSL: &str = include_str!("../shaders/mip.wgsl");
pub(crate) const GUIDED_WGSL: &str = include_str!("../shaders/guided.wgsl");
pub(crate) const LAPLACIAN_WGSL: &str = include_str!("../shaders/laplacian.wgsl");
pub(crate) const VIEW_WGSL: &str = include_str!("../shaders/view.wgsl");
pub(crate) const EXPORT_WGSL: &str = include_str!("../shaders/export.wgsl");
pub(crate) const HISTOGRAM_WGSL: &str = include_str!("../shaders/histogram.wgsl");
pub(crate) const DEBUG_WGSL: &str = include_str!("../shaders/debug.wgsl");

pub(crate) const BLIT_F16_WGSL: &str = r#"
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst_tex);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let px = textureLoad(src_tex, vec2<i32>(id.xy), 0);
    textureStore(dst_tex, vec2<i32>(id.xy), px);
}
"#;

/// Pure-GPU 2-pass TonalityProtection extremes reduction (eliminates blocking CPU readback
/// in `prepare_view`, matching `pointwise::compute_tonality_extremes_cpu` exactly).
/// Expects `src_tex` to be the `(pw, ph)` proxy already evaluated through pre-protection
/// Stage 3 (`BaseCurve` + `ToneLUT` + `ColorEditor` + `SkinTone` + `ColorBalance` + `B&W`).
pub(crate) const TONALITY_REDUCE_WGSL: &str = r#"
struct TonalityReduceUniforms {
    // [src_w, src_h, pw, ph]
    dims: vec4<u32>,
    // [step, 0, 0, 0]
    cfg: vec4<f32>,
    // [knee_low, knee_high, 0.0, 0.0]
    knees: vec4<f32>,
};

@group(0) @binding(0) var<uniform> tr: TonalityReduceUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(3) var<storage, read_write> proxy_luma: array<f32>;
@group(0) @binding(4) var<storage, read_write> out_protection: array<vec4<f32>, 1>;

const TR_LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

fn encode_display_scalar(v: f32) -> f32 {
    let a = abs(v);
    let s = select(-1.0, 1.0, v >= 0.0);
    if (a <= 0.0031308) {
        return s * a * 12.92;
    }
    return s * (1.055 * pow(a, 1.0 / 2.4) - 0.055);
}

@compute @workgroup_size(16, 16)
fn luma_proxy(@builtin(global_invocation_id) id: vec3<u32>) {
    let pw = tr.dims.z;
    let ph = tr.dims.w;
    if (id.x >= pw || id.y >= ph) {
        return;
    }
    let p = textureLoad(src_tex, vec2<i32>(id.xy), 0);
    proxy_luma[id.y * pw + id.x] = dot(p.rgb, TR_LUMA);
}

var<workgroup> smax: array<f32, 256>;
var<workgroup> smin: array<f32, 256>;

@compute @workgroup_size(256, 1, 1)
fn reduce_extremes(@builtin(local_invocation_index) lid: u32) {
    let pw = tr.dims.z;
    let ph = tr.dims.w;
    let total = pw * ph;
    let max_x = i32(pw) - 1;
    let max_y = i32(ph) - 1;

    var local_hi: f32 = 1.0;
    var local_lo: f32 = 0.0;

    for (var idx = lid; idx < total; idx = idx + 256u) {
        let px = i32(idx % pw);
        let py = i32(idx / pw);
        var sum: f32 = 0.0;
        for (var dy = -1; dy <= 1; dy = dy + 1) {
            let ny = clamp(py + dy, 0, max_y);
            let row = u32(ny) * pw;
            for (var dx = -1; dx <= 1; dx = dx + 1) {
                let nx = clamp(px + dx, 0, max_x);
                sum = sum + proxy_luma[row + u32(nx)];
            }
        }
        let avg = sum / 9.0;
        local_hi = max(local_hi, avg);
        local_lo = min(local_lo, avg);
    }

    smax[lid] = local_hi;
    smin[lid] = local_lo;
    workgroupBarrier();

    var stride: u32 = 128u;
    loop {
        if (stride == 0u) {
            break;
        }
        if (lid < stride) {
            smax[lid] = max(smax[lid], smax[lid + stride]);
            smin[lid] = min(smin[lid], smin[lid + stride]);
        }
        workgroupBarrier();
        stride = stride >> 1u;
    }

    if (lid == 0u) {
        let hi_disp = max(encode_display_scalar(smax[0]), 1.0);
        let lo_disp = min(encode_display_scalar(smin[0]), 0.0);
        out_protection[0] = vec4<f32>(tr.knees.x, tr.knees.y, hi_disp, lo_disp);
    }
}
"#;

pub(super) const TONALITY_PROXY_MAX: u32 = 192;
pub(super) const MAX_IDLE_POOL_BYTES: u64 = 1_800_000_000;

pub(super) fn with_rgba16f_storage(src: &str) -> String {
    src.replace("texture_storage_2d<rgba32float, write>", "texture_storage_2d<rgba16float, write>")
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(crate) struct TonalityReduceUniforms {
    pub(super) dims: [u32; 4],
    pub(super) cfg: [f32; 4],
    pub(super) knees: [f32; 4],
}


pub(super) fn compute_pipe(device: &wgpu::Device, source: &str, entry: &str) -> wgpu::ComputePipeline {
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

pub(super) fn storage_tex(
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

pub(super) fn view_of(tex: &wgpu::Texture) -> wgpu::TextureView {
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

pub(super) fn bind(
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
pub(super) fn groups(w: u32, h: u32) -> (u32, u32) {
    (w.div_ceil(16), h.div_ceil(16))
}

/// Precompiled develop pipelines shared across image loads (eliminates first-drag shader stutter).
pub struct DevelopPipelines {
    pub(super) mip: wgpu::ComputePipeline,
    pub(super) debug: wgpu::ComputePipeline,
    pub(super) guided_prep: wgpu::ComputePipeline,
    pub(super) guided_prep_full: wgpu::ComputePipeline,
    pub(super) guided_reduce: wgpu::ComputePipeline,
    pub(super) guided_box_h: wgpu::ComputePipeline,
    pub(super) guided_box_v: wgpu::ComputePipeline,
    pub(super) guided_coef: wgpu::ComputePipeline,
    pub(super) llap_clear: wgpu::ComputePipeline,
    pub(super) llap_down: wgpu::ComputePipeline,
    pub(super) llap_remap: wgpu::ComputePipeline,
    pub(super) llap_accum: wgpu::ComputePipeline,
    pub(super) llap_collapse: wgpu::ComputePipeline,
    pub(super) export: wgpu::ComputePipeline,
    pub(super) export_f16: wgpu::ComputePipeline,
    pub(super) histogram: wgpu::ComputePipeline,
    pub(super) histogram_linear: wgpu::ComputePipeline,
    pub(super) view_module: wgpu::ShaderModule,
    pub(super) sampler: wgpu::Sampler,
    pub(super) optics_lens_f16: wgpu::ComputePipeline,
    pub(super) optics_geom_f16: wgpu::ComputePipeline,
    pub(super) stage3_f16: wgpu::ComputePipeline,
    pub(super) finish_f16: wgpu::ComputePipeline,
    pub(super) blit_f16: wgpu::ComputePipeline,
    pub(super) tonality_luma_proxy: wgpu::ComputePipeline,
    pub(super) tonality_reduce_extremes: wgpu::ComputePipeline,
    pub(super) spatial: SpatialGpuPass,
}

impl DevelopPipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        let view_src = format!("{COMMON_WGSL}\n{VIEW_WGSL}");
        let export_src = format!("{COMMON_WGSL}\n{EXPORT_WGSL}");
        let export_f16_src = with_rgba16f_storage(&export_src);
        let hist_src = format!("{COMMON_WGSL}\n{HISTOGRAM_WGSL}");
        let optics_f16_src = with_rgba16f_storage(OPTICS_WGSL);
        let pointwise_f16_src = with_rgba16f_storage(POINTWISE_WGSL);

        let optics_f16_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop optics f16"),
            source: wgpu::ShaderSource::Wgsl(optics_f16_src.into()),
        });
        let pointwise_f16_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop pointwise f16"),
            source: wgpu::ShaderSource::Wgsl(pointwise_f16_src.into()),
        });
        let tonality_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop tonality reduce"),
            source: wgpu::ShaderSource::Wgsl(TONALITY_REDUCE_WGSL.into()),
        });

        let make_from_mod = |module: &wgpu::ShaderModule, entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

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
            export_f16: compute_pipe(device, &export_f16_src, "main"),
            histogram: compute_pipe(device, &hist_src, "main"),
            histogram_linear: compute_pipe(device, &hist_src, "histogram_from_linear"),
            view_module,
            sampler,
            optics_lens_f16: make_from_mod(&optics_f16_mod, "lens_correct"),
            optics_geom_f16: make_from_mod(&optics_f16_mod, "geometry_warp"),
            stage3_f16: make_from_mod(&pointwise_f16_mod, "stage3_color"),
            finish_f16: make_from_mod(&pointwise_f16_mod, "finish_pass"),
            blit_f16: compute_pipe(device, BLIT_F16_WGSL, "main"),
            tonality_luma_proxy: make_from_mod(&tonality_mod, "luma_proxy"),
            tonality_reduce_extremes: make_from_mod(&tonality_mod, "reduce_extremes"),
            spatial: SpatialGpuPass::new(device),
        }
    }

    pub(super) fn make_view_pipeline(&self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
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

impl DevelopEngine {
    pub(super) fn ensure_view_pipeline(&mut self, format: wgpu::TextureFormat) -> usize {
        if let Some(idx) = self.view_pipelines.iter().position(|(f, _)| *f == format) {
            return idx;
        }
        let pipe = self.pipes.make_view_pipeline(&self.device, format);
        self.view_pipelines.push((format, pipe));
        self.view_pipelines.len() - 1
    }
}
