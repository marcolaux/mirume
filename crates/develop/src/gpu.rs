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

use std::collections::HashMap;
use std::mem::offset_of;
use std::sync::Arc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;
use mirume_raw::{DngFixVignetteRadial, DngWarpRectilinear};
use sha2::{Digest, Sha256};

use crate::compositor::{LayerCompositor, MaskOverlayConfig};
use crate::cpu::{
    Histogram, MomentsQuality, choose_proxy_level, llap_levels, mip_level_count, mip_size,
};
use crate::lut::LutResolver;
use crate::masks::ExternalMaskProvider;
use crate::optics::{DngOptics, GeometryMath, OPTICS_WGSL, OpticsUniforms};
use crate::params::{
    DevelopPlan, DevelopUniforms, GuidedUniforms, LLAP_MAX_LOG, LLAP_MIN_LOG, LLAP_SAMPLES,
    LaplacianUniforms, StageFlags, effective_base_characteristics,
};
use crate::pointwise::{
    COLOR_LUT_LEN, POINTWISE_WGSL, PointwiseUniforms, Stage3Plan, TONE_LUT_1024_LEN,
};
use crate::recipe::EditRecipe;
use crate::retouch::RetouchGpuProcessor;
use crate::spatial::SpatialGpuPass;
use crate::tiles::{RgbaTile, TILE_SIZE, TileImage, srgb_to_linear};

pub(crate) const COMMON_WGSL: &str = include_str!("shaders/common.wgsl");
pub(crate) const MIP_WGSL: &str = include_str!("shaders/mip.wgsl");
pub(crate) const GUIDED_WGSL: &str = include_str!("shaders/guided.wgsl");
pub(crate) const LAPLACIAN_WGSL: &str = include_str!("shaders/laplacian.wgsl");
pub(crate) const VIEW_WGSL: &str = include_str!("shaders/view.wgsl");
pub(crate) const EXPORT_WGSL: &str = include_str!("shaders/export.wgsl");
pub(crate) const HISTOGRAM_WGSL: &str = include_str!("shaders/histogram.wgsl");
pub(crate) const DEBUG_WGSL: &str = include_str!("shaders/debug.wgsl");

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
pub(crate) const TONALITY_REDUCE_WGSL: &str = r#"
struct TonalityReduceUniforms {
    // [src_w, src_h, pw, ph]
    dims: vec4<u32>,
    // [step, base_mode (0=off, 1=AutoSDR, 2=AutoHDR), tone_rgb_active, tone_luma_active]
    cfg: vec4<f32>,
    // [knee_low, knee_high, 0.0, 0.0]
    knees: vec4<f32>,
};

@group(0) @binding(0) var<uniform> tr: TonalityReduceUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var<storage, read> tone_lut: array<vec4<f32>, 1024>;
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

fn decode_display_scalar(v: f32) -> f32 {
    let a = abs(v);
    let s = select(-1.0, 1.0, v >= 0.0);
    if (a <= 0.04045) {
        return s * (a / 12.92);
    }
    return s * pow((a + 0.055) / 1.055, 2.4);
}

fn encode_display3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(encode_display_scalar(c.r), encode_display_scalar(c.g), encode_display_scalar(c.b));
}

fn decode_display3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(decode_display_scalar(c.r), decode_display_scalar(c.g), decode_display_scalar(c.b));
}

fn filmic_curve(x: f32, ceiling: f32) -> f32 {
    let v = max(x, 0.0);
    if (v <= 0.18) {
        return 0.18 * pow(v / 0.18, 1.06);
    }
    let t = v - 0.18;
    let span = ceiling - 0.18;
    let s0 = 1.06;
    return 0.18 + span * (s0 * t) / (span + s0 * t);
}

fn apply_base_curve(rgb: vec3<f32>, mode: f32) -> vec3<f32> {
    if (mode < 0.5) {
        return rgb;
    }
    let ceiling = select(1.0, 4.0, mode > 1.5);
    return vec3<f32>(
        filmic_curve(rgb.r, ceiling),
        filmic_curve(rgb.g, ceiling),
        filmic_curve(rgb.b, ceiling),
    );
}

fn sample_tone_lut_1024(x: f32, ch: u32) -> f32 {
    let clamped = clamp(x, 0.0, 1.0);
    let t = clamped * 1023.0;
    let i0 = min(u32(floor(t)), 1023u);
    let i1 = min(i0 + 1u, 1023u);
    let frac = t - floor(t);
    let v = mix(tone_lut[i0], tone_lut[i1], frac);
    var y = v.r;
    if (ch == 1u) { y = v.g; }
    else if (ch == 2u) { y = v.b; }
    else if (ch == 3u) { y = v.a; }
    return y + (x - clamped);
}

@compute @workgroup_size(16, 16)
fn luma_proxy(@builtin(global_invocation_id) id: vec3<u32>) {
    let pw = tr.dims.z;
    let ph = tr.dims.w;
    if (id.x >= pw || id.y >= ph) {
        return;
    }
    let step = max(u32(tr.cfg.x + 0.5), 1u);
    let sx = min(id.x * step, tr.dims.x - 1u);
    let sy = min(id.y * step, tr.dims.y - 1u);
    let p = textureLoad(src_tex, vec2<i32>(i32(sx), i32(sy)), 0);
    var c = apply_base_curve(p.rgb, tr.cfg.y);
    if (tr.cfg.z > 0.5 || tr.cfg.w > 0.5) {
        var d = encode_display3(c);
        if (tr.cfg.z > 0.5) {
            d = vec3<f32>(
                sample_tone_lut_1024(d.r, 0u),
                sample_tone_lut_1024(d.g, 1u),
                sample_tone_lut_1024(d.b, 2u),
            );
        }
        if (tr.cfg.w > 0.5) {
            let y = dot(d, TR_LUMA);
            if (y > 1e-5) {
                d = d * (sample_tone_lut_1024(y, 3u) / y);
            }
        }
        c = decode_display3(d);
    }
    proxy_luma[id.y * pw + id.x] = dot(c, TR_LUMA);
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

const TONALITY_PROXY_MAX: u32 = 192;
const MAX_IDLE_POOL_BYTES: u64 = 1_800_000_000;

fn with_rgba16f_storage(src: &str) -> String {
    src.replace("texture_storage_2d<rgba32float, write>", "texture_storage_2d<rgba16float, write>")
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct TonalityReduceUniforms {
    dims: [u32; 4],
    cfg: [f32; 4],
    knees: [f32; 4],
}

/// Telemetry for the intermediate texture pool inside [`DevelopEngine`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TexturePoolStats {
    pub allocations: u64,
    pub reuses: u64,
    pub pooled_textures: usize,
    pub pooled_bytes: u64,
}

/// Telemetry for stage-specific sub-hash cache hits inside [`DevelopEngine`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageCacheStats {
    pub stage1_lens_hits: u64,
    pub stage2a_nr_moire_hits: u64,
    pub stage2b_pre_core_hits: u64,
    pub stage2c_core_hits: u64,
    pub stage4c_pre_finish_hits: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PoolKey {
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
}

fn format_bytes_per_pixel(format: wgpu::TextureFormat) -> u64 {
    match format {
        wgpu::TextureFormat::Rgba16Float => 8,
        wgpu::TextureFormat::Rgba32Float => 16,
        wgpu::TextureFormat::R32Float => 4,
        _ => 8,
    }
}

fn pool_key_bytes(key: PoolKey) -> u64 {
    u64::from(key.width.max(1)) * u64::from(key.height.max(1)) * format_bytes_per_pixel(key.format)
}

#[derive(Default)]
struct TexturePool {
    free: HashMap<PoolKey, Vec<wgpu::Texture>>,
    allocations: u64,
    reuses: u64,
    pooled_textures: usize,
    pooled_bytes: u64,
}

impl TexturePool {
    fn acquire(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        (w, h): (u32, u32),
        format: wgpu::TextureFormat,
    ) -> wgpu::Texture {
        let key = PoolKey { width: w.max(1), height: h.max(1), format };
        if let Some(bucket) = self.free.get_mut(&key)
            && let Some(tex) = bucket.pop()
        {
            self.reuses += 1;
            self.pooled_textures = self.pooled_textures.saturating_sub(1);
            self.pooled_bytes = self.pooled_bytes.saturating_sub(pool_key_bytes(key));
            return tex;
        }
        self.allocations += 1;
        storage_tex(
            device,
            label,
            (key.width, key.height),
            format,
            wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        )
    }

    fn release(&mut self, tex: wgpu::Texture) {
        let usage = tex.usage();
        if !usage.contains(wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING) {
            return;
        }
        let key = PoolKey { width: tex.width(), height: tex.height(), format: tex.format() };
        let bytes = pool_key_bytes(key);
        let max_per_key = if bytes > 256 * 1024 * 1024 { 2 } else { 4 };
        if self.free.get(&key).is_some_and(|v| v.len() >= max_per_key) {
            return;
        }
        while self.pooled_bytes.saturating_add(bytes) > MAX_IDLE_POOL_BYTES {
            let victim = self
                .free
                .iter()
                .find(|&(k, v)| *k != key && !v.is_empty())
                .or_else(|| self.free.iter().find(|&(_, v)| !v.is_empty()))
                .map(|(k, _)| *k);
            let Some(vk) = victim else { break };
            if let Some(bucket) = self.free.get_mut(&vk)
                && bucket.pop().is_some()
            {
                self.pooled_textures = self.pooled_textures.saturating_sub(1);
                self.pooled_bytes = self.pooled_bytes.saturating_sub(pool_key_bytes(vk));
            }
        }
        if self.pooled_bytes.saturating_add(bytes) > MAX_IDLE_POOL_BYTES {
            return;
        }
        self.free.entry(key).or_default().push(tex);
        self.pooled_textures += 1;
        self.pooled_bytes += bytes;
    }

    fn evict_other_dimensions(&mut self, keep_w: u32, keep_h: u32) {
        self.free.retain(|k, v| {
            if k.width == keep_w && k.height == keep_h {
                true
            } else {
                let count = v.len();
                self.pooled_textures = self.pooled_textures.saturating_sub(count);
                self.pooled_bytes = self.pooled_bytes.saturating_sub(pool_key_bytes(*k) * count as u64);
                false
            }
        });
    }

    fn clear(&mut self) {
        self.free.clear();
        self.pooled_textures = 0;
        self.pooled_bytes = 0;
    }

    fn stats(&self) -> TexturePoolStats {
        TexturePoolStats {
            allocations: self.allocations,
            reuses: self.reuses,
            pooled_textures: self.pooled_textures,
            pooled_bytes: self.pooled_bytes,
        }
    }
}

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
    export_f16: wgpu::ComputePipeline,
    histogram: wgpu::ComputePipeline,
    histogram_linear: wgpu::ComputePipeline,
    view_module: wgpu::ShaderModule,
    sampler: wgpu::Sampler,
    optics_lens_f16: wgpu::ComputePipeline,
    optics_geom_f16: wgpu::ComputePipeline,
    stage3_f16: wgpu::ComputePipeline,
    finish_f16: wgpu::ComputePipeline,
    blit_f16: wgpu::ComputePipeline,
    tonality_luma_proxy: wgpu::ComputePipeline,
    tonality_reduce_extremes: wgpu::ComputePipeline,
    spatial: SpatialGpuPass,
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

struct ExtendedCache {
    recipe_hash: String,
    out_size: (u32, u32),
    texture: wgpu::Texture,
    view_binds: Vec<(wgpu::TextureFormat, wgpu::BindGroup)>,
}

/// Cached Guided/Local-Laplacian compute resources for extended pre-core outputs
/// so dragging Exposure/HDR/Clarity with active Lens/NR/Moiré allocates 0 GPU objects.
struct ExtCoreCache {
    input_key: [u8; 32],
    width: u32,
    height: u32,
    guided: GuidedResources,
    llap: LaplacianResources,
    moments_cache: Option<([u32; 3], MomentsQuality)>,
    guided_cache: Option<([u32; 6], MomentsQuality)>,
    llap_cache: Option<([u32; 4], MomentsQuality)>,
    uniforms_buf: wgpu::Buffer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StageCacheSlot {
    Stage1Lens,
    Stage2aNrMoire,
    Stage2bPreCore,
    Stage2cCore,
    Stage4cPreFinish,
}

#[derive(Default)]
struct ExtendedStageCaches {
    stage1_lens: Option<([u8; 32], wgpu::Texture)>,
    stage2a_nr_moire: Option<([u8; 32], wgpu::Texture)>,
    stage2b_pre_core: Option<([u8; 32], wgpu::Texture)>,
    stage2c_core: Option<([u8; 32], wgpu::Texture)>,
    stage4c_pre_finish: Option<([u8; 32], (u32, u32), wgpu::Texture)>,
    ext_core: Option<ExtCoreCache>,
}

impl ExtendedStageCaches {
    fn get_tex(&self, slot: StageCacheSlot) -> Option<&wgpu::Texture> {
        match slot {
            StageCacheSlot::Stage1Lens => self.stage1_lens.as_ref().map(|(_, t)| t),
            StageCacheSlot::Stage2aNrMoire => self.stage2a_nr_moire.as_ref().map(|(_, t)| t),
            StageCacheSlot::Stage2bPreCore => self.stage2b_pre_core.as_ref().map(|(_, t)| t),
            StageCacheSlot::Stage2cCore => self.stage2c_core.as_ref().map(|(_, t)| t),
            StageCacheSlot::Stage4cPreFinish => self.stage4c_pre_finish.as_ref().map(|(_, _, t)| t),
        }
    }

    fn clear_into_pool(&mut self, pool: &mut TexturePool) {
        if let Some((_, t)) = self.stage1_lens.take() {
            pool.release(t);
        }
        if let Some((_, t)) = self.stage2a_nr_moire.take() {
            pool.release(t);
        }
        if let Some((_, t)) = self.stage2b_pre_core.take() {
            pool.release(t);
        }
        if let Some((_, t)) = self.stage2c_core.take() {
            pool.release(t);
        }
        if let Some((_, _, t)) = self.stage4c_pre_finish.take() {
            pool.release(t);
        }
        self.ext_core = None;
    }

    fn invalidate_from_stage3(&mut self, pool: &mut TexturePool) {
        if let Some((_, _, t)) = self.stage4c_pre_finish.take() {
            pool.release(t);
        }
    }
}

enum WorkingTex {
    Source,
    Cached(StageCacheSlot),
    Owned(wgpu::Texture),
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
    extended_cache: Option<ExtendedCache>,
    stage_caches: ExtendedStageCaches,
    use_extended_view: bool,
}

/// Production GPU develop engine for live editing, histograms, and tiled export.
pub struct DevelopEngine {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipes: DevelopPipelines,
    uniforms_buf: wgpu::Buffer,
    optics_lens_u_buf: wgpu::Buffer,
    optics_geom_u_buf: wgpu::Buffer,
    stage3_u_buf: wgpu::Buffer,
    finish_u_buf: wgpu::Buffer,
    tone_lut_buf: wgpu::Buffer,
    color_lut_buf: wgpu::Buffer,
    lut_data_buf: wgpu::Buffer,
    lut_data_cap: usize,
    lut_cache_key: Option<Vec<(String, u32, u32)>>,
    tonality_u_buf: wgpu::Buffer,
    tonality_luma_buf: wgpu::Buffer,
    tonality_extremes_buf: wgpu::Buffer,
    view_pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    active: Option<LoadedImage>,
    hist_buf: wgpu::Buffer,
    hist_read: wgpu::Buffer,
    hist_linear_u_buf: wgpu::Buffer,
    dng_optics: Option<DngOptics>,
    lut_resolver: Option<Arc<dyn LutResolver>>,
    is_raw: bool,
    as_shot_wb: Option<(f64, f64)>,
    compositor: LayerCompositor,
    retouch_gpu: RetouchGpuProcessor,
    external_masks: Option<Arc<ExternalMaskProvider>>,
    external_masks_tag: u64,
    active_layer_index: Option<usize>,
    mask_overlay: MaskOverlayConfig,
    source_tag: u64,
    tex_pool: TexturePool,
    stage_cache_stats: StageCacheStats,
    offscreen_target: Option<((u32, u32), wgpu::Texture)>,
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
        let optics_lens_u_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop optics lens uniforms"),
            size: std::mem::size_of::<OpticsUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let optics_geom_u_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop optics geom uniforms"),
            size: std::mem::size_of::<OpticsUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let stage3_u_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop stage3 uniforms"),
            size: std::mem::size_of::<PointwiseUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let finish_u_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop finish uniforms"),
            size: std::mem::size_of::<PointwiseUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tone_lut_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop tone_lut 1024"),
            size: (TONE_LUT_1024_LEN * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let color_lut_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop color_lut 361x2"),
            size: (COLOR_LUT_LEN * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lut_data_cap = 16usize;
        let lut_data_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop 3d lut data"),
            size: lut_data_cap as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tonality_u_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop tonality reduce uniforms"),
            size: std::mem::size_of::<TonalityReduceUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tonality_luma_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop tonality proxy luma"),
            size: u64::from(TONALITY_PROXY_MAX * TONALITY_PROXY_MAX * 4),
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let tonality_extremes_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop tonality extremes"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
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
        let hist_linear_u_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop histogram linear cfg"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let compositor = LayerCompositor::new(&device);
        let retouch_gpu = RetouchGpuProcessor::new(&device);
        Self {
            device,
            queue,
            pipes,
            uniforms_buf,
            optics_lens_u_buf,
            optics_geom_u_buf,
            stage3_u_buf,
            finish_u_buf,
            tone_lut_buf,
            color_lut_buf,
            lut_data_buf,
            lut_data_cap,
            lut_cache_key: None,
            tonality_u_buf,
            tonality_luma_buf,
            tonality_extremes_buf,
            view_pipelines: Vec::new(),
            active: None,
            hist_buf,
            hist_read,
            hist_linear_u_buf,
            dng_optics: None,
            lut_resolver: None,
            is_raw: false,
            as_shot_wb: None,
            compositor,
            retouch_gpu,
            external_masks: None,
            external_masks_tag: 0,
            active_layer_index: None,
            mask_overlay: MaskOverlayConfig::default(),
            source_tag: 0,
            tex_pool: TexturePool::default(),
            stage_cache_stats: StageCacheStats::default(),
            offscreen_target: None,
        }
    }

    /// Returns texture pooling allocation & reuse telemetry.
    pub fn texture_pool_stats(&self) -> TexturePoolStats {
        self.tex_pool.stats()
    }

    /// Returns stage-specific cache hit counters for the extended pipeline.
    pub fn stage_cache_stats(&self) -> StageCacheStats {
        self.stage_cache_stats
    }

    /// Attaches optional embedded DNG `WarpRectilinear` / `FixVignetteRadial` opcodes
    /// applied when `BaseCharacteristics.vendor_lens_correction` is enabled.
    pub fn set_dng_opcodes(
        &mut self,
        warp: Option<DngWarpRectilinear>,
        vignette: Option<DngFixVignetteRadial>,
    ) {
        self.dng_optics = if warp.is_none() && vignette.is_none() {
            None
        } else {
            Some(DngOptics { warp, vignette })
        };
        if let Some(a) = self.active.as_mut() {
            if let Some(prev) = a.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            a.stage_caches.clear_into_pool(&mut self.tex_pool);
        }
    }

    /// Attaches a custom [`LutResolver`] (in addition to the bundled `spektrafilm` registry fallback).
    pub fn set_lut_resolver(&mut self, resolver: Option<Arc<dyn LutResolver>>) {
        self.lut_resolver = resolver;
        self.lut_cache_key = None;
        if let Some(a) = self.active.as_mut() {
            if let Some(prev) = a.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            a.stage_caches.invalidate_from_stage3(&mut self.tex_pool);
        }
    }

    /// Marks whether the currently loaded source is a scene-referred RAW (`true`) or a
    /// display-referred raster such as JPEG/PNG/HEIC (`false`).
    ///
    /// When `is_raw` is `true`, normalized recipes (`recipe.base == None`) default to
    /// `BaseToneCurve::Auto` and `highlight_recovery = true`, and switching to
    /// `BaseToneCurve::Linear` or `highlight_recovery = false` genuinely updates the output.
    pub fn set_is_raw(&mut self, is_raw: bool) {
        if self.is_raw != is_raw {
            self.is_raw = is_raw;
            if let Some(a) = self.active.as_mut() {
                if let Some(prev) = a.extended_cache.take() {
                    self.tex_pool.release(prev.texture);
                }
                a.stage_caches.clear_into_pool(&mut self.tex_pool);
            }
        }
    }

    pub fn is_raw(&self) -> bool {
        self.is_raw
    }

    /// Sets the source asset's as-shot white balance `(kelvin, tint)` baseline so
    /// `recipe.white_balance` adapts smoothly relative to `as_shot` instead of jumping
    /// relative to hardcoded `6500 K`. Pass `None` for the `6500 K / 0` neutral baseline.
    pub fn set_as_shot_wb(&mut self, wb: Option<(f64, f64)>) {
        if self.as_shot_wb != wb {
            self.as_shot_wb = wb;
            if let Some(a) = self.active.as_mut() {
                if let Some(prev) = a.extended_cache.take() {
                    self.tex_pool.release(prev.texture);
                }
                a.stage_caches.clear_into_pool(&mut self.tex_pool);
            }
        }
    }

    pub fn as_shot_wb(&self) -> Option<(f64, f64)> {
        self.as_shot_wb
    }

    /// Attaches externally computed AI (`Subject`, `People`, `Select`) and Portrait (`Face`) R8 masks.
    pub fn set_external_masks(&mut self, masks: Option<Arc<ExternalMaskProvider>>) {
        self.external_masks = masks;
        self.external_masks_tag = self.external_masks_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
        if let Some(a) = self.active.as_mut() {
            if let Some(prev) = a.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            a.stage_caches.invalidate_from_stage3(&mut self.tex_pool);
        }
    }

    /// Sets the currently active/dragged layer index for O(1) `below_active_cache` slider drags.
    pub fn set_active_layer_index(&mut self, index: Option<usize>) {
        self.active_layer_index = index;
    }

    /// Configures the on-GPU Red Mask Overlay (`M` shortcut).
    pub fn set_mask_overlay(&mut self, overlay: MaskOverlayConfig) {
        if self.mask_overlay != overlay {
            self.mask_overlay = overlay;
            if let Some(a) = self.active.as_mut() {
                if let Some(prev) = a.extended_cache.take() {
                    self.tex_pool.release(prev.texture);
                }
                a.stage_caches.invalidate_from_stage3(&mut self.tex_pool);
            }
        }
    }

    pub fn mask_overlay(&self) -> MaskOverlayConfig {
        self.mask_overlay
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
        if let Some(mut old) = self.active.take() {
            if let Some(prev) = old.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            old.stage_caches.clear_into_pool(&mut self.tex_pool);
        }
        self.tex_pool.clear();
        self.offscreen_target = None;
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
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
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
        self.replace_active_image(loaded);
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
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
        self.replace_active_image(loaded);
    }

    fn load_rgba16f_bytes(&mut self, width: u32, height: u32, bytes: &[u8], orientation: u16) {
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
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
        self.replace_active_image(loaded);
    }

    fn replace_active_image(&mut self, loaded: LoadedImage) {
        let (w, h) = (loaded.width, loaded.height);
        if let Some(mut old) = self.active.replace(loaded) {
            if let Some(prev) = old.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            old.stage_caches.clear_into_pool(&mut self.tex_pool);
        }
        self.tex_pool.evict_other_dimensions(w, h);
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
            extended_cache: None,
            stage_caches: ExtendedStageCaches::default(),
            use_extended_view: false,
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

    fn readback_texture_rgba_f32(&self, tex: &wgpu::Texture, w: u32, h: u32) -> Option<Vec<[f32; 4]>> {
        let bpp: u32 = match tex.format() {
            wgpu::TextureFormat::Rgba16Float => 8,
            wgpu::TextureFormat::Rgba32Float => 16,
            _ => return None,
        };
        let unpadded = w * bpp;
        let row_bytes = unpadded.div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop texture readback"),
            size: u64::from(row_bytes) * u64::from(h),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop readback"),
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map texture readback"));
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        let mapped = slice.get_mapped_range().ok()?;
        let mut pixels = Vec::with_capacity(w as usize * h as usize);
        if bpp == 8 {
            let row_stride = (row_bytes / 2) as usize;
            let all: &[u16] = bytemuck::cast_slice(&mapped);
            for y in 0..h as usize {
                let start = y * row_stride;
                for x in 0..w as usize {
                    let i = start + x * 4;
                    pixels.push([
                        half::f16::from_bits(all[i]).to_f32(),
                        half::f16::from_bits(all[i + 1]).to_f32(),
                        half::f16::from_bits(all[i + 2]).to_f32(),
                        half::f16::from_bits(all[i + 3]).to_f32(),
                    ]);
                }
            }
        } else {
            let row_stride = (row_bytes / 16) as usize;
            let all: &[[f32; 4]] = bytemuck::cast_slice(&mapped);
            for y in 0..h as usize {
                let start = y * row_stride;
                pixels.extend_from_slice(&all[start..start + w as usize]);
            }
        }
        drop(mapped);
        buf.unmap();
        Some(pixels)
    }

    fn encode_blit_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
    ) {
        let bg = bind(
            &self.device,
            &self.pipes.blit_f16.get_bind_group_layout(0),
            &[
                (0, wgpu::BindingResource::TextureView(src_v)),
                (1, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop blit f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.blit_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    fn blit_to_pooled_f16(&mut self, src: &wgpu::Texture, w: u32, h: u32, label: &str) -> wgpu::Texture {
        let dst = self.tex_pool.acquire(&self.device, label, (w, h), wgpu::TextureFormat::Rgba16Float);
        let sv = view_of(src);
        let dv = view_of(&dst);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some(label),
        });
        self.encode_blit_f16(&mut enc, &sv, &dv, w, h);
        self.queue.submit([enc.finish()]);
        dst
    }

    fn encode_optics_lens_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
        lu: &OpticsUniforms,
    ) {
        self.queue.write_buffer(&self.optics_lens_u_buf, 0, bytemuck::bytes_of(lu));
        let bg = bind(
            &self.device,
            &self.pipes.optics_lens_f16.get_bind_group_layout(0),
            &[
                (0, self.optics_lens_u_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src_v)),
                (2, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop optics lens f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.optics_lens_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    fn encode_optics_geom_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        out_w: u32,
        out_h: u32,
        gu: &OpticsUniforms,
    ) {
        self.queue.write_buffer(&self.optics_geom_u_buf, 0, bytemuck::bytes_of(gu));
        let bg = bind(
            &self.device,
            &self.pipes.optics_geom_f16.get_bind_group_layout(0),
            &[
                (0, self.optics_geom_u_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src_v)),
                (2, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop optics geom f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.optics_geom_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(out_w, out_h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    /// Encodes Stage 3 pointwise pass (including pure-GPU 2-pass `TonalityProtection`
    /// extremes reduction + GPU-side `copy_buffer_to_buffer` uniform patch, with ZERO
    /// CPU readback!) into `enc`.
    #[allow(clippy::too_many_arguments)]
    fn encode_stage3_f16(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
        stage3: &Stage3Plan,
    ) {
        let mut u = stage3.uniforms;
        u.dims[0] = w as f32;
        u.dims[1] = h as f32;
        self.queue.write_buffer(&self.stage3_u_buf, 0, bytemuck::bytes_of(&u));
        self.queue
            .write_buffer(&self.tone_lut_buf, 0, bytemuck::cast_slice(&stage3.tone_lut.data));
        self.queue
            .write_buffer(&self.color_lut_buf, 0, bytemuck::cast_slice(&stage3.color_lut.data));

        // Reuse 3D LUT storage buffer and skip redundant uploads when LUT stack is unchanged.
        let lut_key = stage3.lut_stack.cache_key();
        if self.lut_cache_key.as_ref() != Some(&lut_key) {
            let lut_bytes: &[u8] = bytemuck::cast_slice(&stage3.lut_gpu_data);
            let needed = lut_bytes.len().max(16);
            if needed > self.lut_data_cap {
                self.lut_data_cap = needed.next_power_of_two();
                self.lut_data_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("develop 3d lut data"),
                    size: self.lut_data_cap as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.queue.write_buffer(&self.lut_data_buf, 0, lut_bytes);
            self.lut_cache_key = Some(lut_key);
        }

        // Pure-GPU TonalityProtection extremes reduction (NO blocking CPU readback!).
        if stage3.uniforms.flags1[1] > 0.5 {
            let step = w.max(h).div_ceil(TONALITY_PROXY_MAX).max(1);
            let pw = (w / step).max(1);
            let ph = (h / step).max(1);
            let tru = TonalityReduceUniforms {
                dims: [w, h, pw, ph],
                cfg: [step as f32, u.dims[2], u.dims[3], u.flags0[0]],
                knees: [u.protection[0], u.protection[1], 0.0, 0.0],
            };
            self.queue.write_buffer(&self.tonality_u_buf, 0, bytemuck::bytes_of(&tru));

            let luma_bg = bind(
                &self.device,
                &self.pipes.tonality_luma_proxy.get_bind_group_layout(0),
                &[
                    (0, self.tonality_u_buf.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(src_v)),
                    (2, self.tone_lut_buf.as_entire_binding()),
                    (3, self.tonality_luma_buf.as_entire_binding()),
                ],
            );
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop tonality luma proxy"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.tonality_luma_proxy);
                pass.set_bind_group(0, &luma_bg, &[]);
                let (gx, gy) = groups(pw, ph);
                pass.dispatch_workgroups(gx, gy, 1);
            }

            let red_bg = bind(
                &self.device,
                &self.pipes.tonality_reduce_extremes.get_bind_group_layout(0),
                &[
                    (0, self.tonality_u_buf.as_entire_binding()),
                    (3, self.tonality_luma_buf.as_entire_binding()),
                    (4, self.tonality_extremes_buf.as_entire_binding()),
                ],
            );
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop tonality reduce extremes"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.tonality_reduce_extremes);
                pass.set_bind_group(0, &red_bg, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }

            // Patch `PointwiseUniforms.protection` directly on the GPU before `stage3_color`!
            enc.copy_buffer_to_buffer(
                &self.tonality_extremes_buf,
                0,
                &self.stage3_u_buf,
                offset_of!(PointwiseUniforms, protection) as u64,
                16,
            );
        }

        let bg = bind(
            &self.device,
            &self.pipes.stage3_f16.get_bind_group_layout(0),
            &[
                (0, self.stage3_u_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src_v)),
                (2, wgpu::BindingResource::TextureView(dst_v)),
                (3, self.tone_lut_buf.as_entire_binding()),
                (4, self.color_lut_buf.as_entire_binding()),
                (5, self.lut_data_buf.as_entire_binding()),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop stage3 f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.stage3_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_finish_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
        stage3: &Stage3Plan,
        render_scale: f32,
    ) {
        let mut u = stage3.uniforms;
        u.fin_frame[0] = w as f32;
        u.fin_frame[1] = h as f32;
        u.fin_frame[2] = render_scale;
        self.queue.write_buffer(&self.finish_u_buf, 0, bytemuck::bytes_of(&u));
        let bg = bind(
            &self.device,
            &self.pipes.finish_f16.get_bind_group_layout(0),
            &[
                (0, self.finish_u_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src_v)),
                (2, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop finish f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.finish_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    /// Runs Guided / Local-Laplacian / `develop()` on a cached pre-core texture,
    /// reusing `ExtCoreCache` so dragging Exposure/HDR/Clarity with active NR/Moiré/Lens
    /// skips Moments/Guided/Local-Laplacian rebuilds and allocates 0 GPU objects.
    fn run_core_on_cached_slot(
        &mut self,
        slot: StageCacheSlot,
        input_key: [u8; 32],
        w: u32,
        h: u32,
        plan: &DevelopPlan,
        core_u: DevelopUniforms,
    ) -> Option<wgpu::Texture> {
        let need_rebuild_res = self
            .active
            .as_ref()?
            .stage_caches
            .ext_core
            .as_ref()
            .is_none_or(|c| c.input_key != input_key || c.width != w || c.height != h);

        if need_rebuild_res {
            let proxy_level = choose_proxy_level(w, h);
            let (guided, llap) = {
                let loaded = self.active.as_ref()?;
                let src_tex = loaded.stage_caches.get_tex(slot)?;
                let guided = self.build_guided(src_tex, w, h, proxy_level, 1);
                let llap = self.build_laplacian(&guided.textures[3], guided.proxy_size);
                (guided, llap)
            };
            let uniforms_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("develop ext core u"),
                size: std::mem::size_of::<DevelopUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let loaded = self.active.as_mut()?;
            loaded.stage_caches.ext_core = Some(ExtCoreCache {
                input_key,
                width: w,
                height: h,
                guided,
                llap,
                moments_cache: None,
                guided_cache: None,
                llap_cache: None,
                uniforms_buf,
            });
        }

        let out = self
            .tex_pool
            .acquire(&self.device, "develop ext core out", (w, h), wgpu::TextureFormat::Rgba16Float);

        let loaded = self.active.as_mut()?;
        let ec = loaded.stage_caches.ext_core.as_mut()?;
        let (pw, ph) = ec.guided.proxy_size;
        let (gx, gy) = groups(pw, ph);

        let m_key = plan.moments_key();
        let need_moments = ec.moments_cache != Some((m_key, MomentsQuality::Full));
        let g_key = plan.guided_key();
        let need_guided = need_moments || ec.guided_cache != Some((g_key, MomentsQuality::Full));
        let l_key = plan.llap_key();
        let need_llap = plan.llap_active && (need_moments || ec.llap_cache != Some((l_key, MomentsQuality::Full)));

        if need_moments || need_guided {
            let scale = pw as f32 / w as f32;
            let gu = GuidedUniforms {
                wb: [plan.wb[0], plan.wb[1], plan.wb[2], 0.0],
                cfg: [
                    (plan.guided_radius * scale).round().max(1.0),
                    plan.guided_eps,
                    if plan.plain_blur { 1.0 } else { 0.0 },
                    (1u32 << ec.guided.proxy_level) as f32,
                ],
            };
            self.queue.write_buffer(&ec.guided.uniform, 0, bytemuck::bytes_of(&gu));
        }
        if need_llap && ec.llap.n_levels >= 2 {
            let step = (LLAP_MAX_LOG - LLAP_MIN_LOG) / (LLAP_SAMPLES - 1) as f32;
            for (k, k_buf) in ec.llap.k_uniforms.iter().enumerate() {
                let lu = LaplacianUniforms {
                    p0: [LLAP_MIN_LOG + k as f32 * step, plan.llap_sigma_r, LLAP_MIN_LOG, LLAP_MAX_LOG],
                    p1: [k as f32, LLAP_SAMPLES as f32, 0.0, 0.0],
                };
                self.queue.write_buffer(k_buf, 0, bytemuck::bytes_of(&lu));
            }
        }

        let mut u = core_u;
        u.sizes = [w as f32, h as f32, pw as f32, ph as f32];
        u.view = [0.0, 0.0, 1.0, 0.0];
        u.dest = [w as f32, h as f32, 1.0, 1.0];
        self.queue.write_buffer(&ec.uniforms_buf, 0, bytemuck::bytes_of(&u));

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop ext core cached"),
        });

        if need_moments {
            let mut pass = enc.begin_compute_pass(&Default::default());
            match &ec.guided.moments_full {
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
            ec.moments_cache = Some((m_key, MomentsQuality::Full));
        }

        if need_guided {
            let mut pass = enc.begin_compute_pass(&Default::default());
            let pipes = [
                &self.pipes.guided_box_h,
                &self.pipes.guided_box_v,
                &self.pipes.guided_coef,
                &self.pipes.guided_box_h,
                &self.pipes.guided_box_v,
            ];
            for (step, pipe) in pipes.iter().enumerate() {
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &ec.guided.steps[step], &[]);
                match step {
                    0 | 3 => pass.dispatch_workgroups(pw.div_ceil(256), ph, 1),
                    1 | 4 => pass.dispatch_workgroups(ph.div_ceil(256), pw, 1),
                    _ => pass.dispatch_workgroups(gx, gy, 1),
                }
            }
            ec.guided_cache = Some((g_key, MomentsQuality::Full));
        }

        if need_llap {
            if ec.llap.n_levels >= 2 {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pipes.llap_down);
                for (l, b) in ec.llap.g_down_binds.iter().enumerate() {
                    let (dw, dh) = ec.llap.sizes[l + 1];
                    let (dgx, dgy) = groups(dw, dh);
                    pass.set_bind_group(0, b, &[]);
                    pass.dispatch_workgroups(dgx, dgy, 1);
                }
                pass.set_pipeline(&self.pipes.llap_clear);
                for (l, b) in ec.llap.clear_acc_binds.iter().enumerate() {
                    let (lw, lh) = ec.llap.sizes[l];
                    let (lgx, lgy) = groups(lw, lh);
                    pass.set_bind_group(0, b, &[]);
                    pass.dispatch_workgroups(lgx, lgy, 1);
                }
                {
                    let (cw, ch) = ec.llap.sizes[ec.llap.n_levels - 1];
                    let (cgx, cgy) = groups(cw, ch);
                    pass.set_bind_group(0, &ec.llap.clear_coarsest_bind, &[]);
                    pass.dispatch_workgroups(cgx, cgy, 1);
                }
                for k in 0..LLAP_SAMPLES {
                    pass.set_pipeline(&self.pipes.llap_remap);
                    pass.set_bind_group(0, &ec.llap.remap_binds[k], &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                    pass.set_pipeline(&self.pipes.llap_down);
                    for (l, b) in ec.llap.r_down_binds.iter().enumerate() {
                        let (dw, dh) = ec.llap.sizes[l + 1];
                        let (dgx, dgy) = groups(dw, dh);
                        pass.set_bind_group(0, b, &[]);
                        pass.dispatch_workgroups(dgx, dgy, 1);
                    }
                    pass.set_pipeline(&self.pipes.llap_accum);
                    for (l, b) in ec.llap.accum_binds[k].iter().enumerate() {
                        let (lw, lh) = ec.llap.sizes[l];
                        let (lgx, lgy) = groups(lw, lh);
                        pass.set_bind_group(0, b, &[]);
                        pass.dispatch_workgroups(lgx, lgy, 1);
                    }
                }
                pass.set_pipeline(&self.pipes.llap_collapse);
                for l in (0..ec.llap.n_levels - 1).rev() {
                    let (lw, lh) = ec.llap.sizes[l];
                    let (lgx, lgy) = groups(lw, lh);
                    pass.set_bind_group(0, &ec.llap.collapse_binds[l], &[]);
                    pass.dispatch_workgroups(lgx, lgy, 1);
                }
            }
            ec.llap_cache = Some((l_key, MomentsQuality::Full));
        }

        let src_tex = loaded.stage_caches.get_tex(slot)?;
        let ec_ref = loaded.stage_caches.ext_core.as_ref()?;
        let src_v = src_tex.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let ab_v = view_of(&ec_ref.guided.textures[2]);
        let llap_v = view_of(&ec_ref.llap.collapse_pyr[0]);
        let out_v = view_of(&out);
        let bg = bind(
            &self.device,
            &self.pipes.export_f16.get_bind_group_layout(0),
            &[
                (0, ec_ref.uniforms_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&src_v)),
                (2, wgpu::BindingResource::TextureView(&ab_v)),
                (3, wgpu::BindingResource::TextureView(&llap_v)),
                (4, wgpu::BindingResource::TextureView(&out_v)),
            ],
        );
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipes.export_f16);
            pass.set_bind_group(0, &bg, &[]);
            let (fgx, fgy) = groups(w, h);
            pass.dispatch_workgroups(fgx, fgy, 1);
        }
        self.queue.submit([enc.finish()]);
        Some(out)
    }

    fn hash_stage1_lens(
        &self,
        w: u32,
        h: u32,
        has_pre_lens: bool,
        lu: Option<&OpticsUniforms>,
    ) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s1_lens");
        hsh.update(self.source_tag.to_le_bytes());
        hsh.update(w.to_le_bytes());
        hsh.update(h.to_le_bytes());
        hsh.update([u8::from(has_pre_lens)]);
        if let Some(u) = lu {
            hsh.update(bytemuck::bytes_of(u));
        }
        hsh.finalize().into()
    }

    fn hash_stage2a_nr_moire(stage1_key: &[u8; 32], flags: StageFlags, norm: &EditRecipe) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s2a_nr_moire");
        hsh.update(stage1_key);
        hsh.update([u8::from(flags.has_noise_reduction), u8::from(flags.has_moire)]);
        if flags.has_noise_reduction
            && let Some(nr) = norm.noise_reduction
        {
            for opt in [nr.luminance, nr.color, nr.detail] {
                match opt {
                    Some(v) => {
                        hsh.update([1u8]);
                        hsh.update(v.to_bits().to_le_bytes());
                    }
                    None => hsh.update([0u8]),
                }
            }
        }
        if flags.has_moire
            && let Some(m) = norm.moire
        {
            match m.amount {
                Some(v) => {
                    hsh.update([1u8]);
                    hsh.update(v.to_bits().to_le_bytes());
                }
                None => hsh.update([0u8]),
            }
        }
        hsh.finalize().into()
    }

    fn hash_stage2b_pre_core(stage2a_key: &[u8; 32], flags: StageFlags, norm: &EditRecipe) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s2b_pre_core");
        hsh.update(stage2a_key);
        hsh.update([
            u8::from(flags.has_dehaze),
            u8::from(flags.has_adaptive_tone),
            u8::from(flags.has_monochrome_structure),
        ]);
        if flags.has_dehaze
            && let Some(dh) = norm.dehaze
        {
            hsh.update(dh.amount.to_bits().to_le_bytes());
        }
        if flags.has_adaptive_tone
            && let Some(at) = norm.adaptive_tone
        {
            for v in [at.dynamic_brightness, at.amplify_whites, at.amplify_blacks, at.soft_contrast] {
                hsh.update(v.to_bits().to_le_bytes());
            }
        }
        if flags.has_monochrome_structure
            && let Some(m) = norm.monochrome
        {
            for v in [
                m.structure,
                m.structure_shadows,
                m.structure_midtones,
                m.structure_highlights,
                m.fine_structure,
            ] {
                hsh.update(v.to_bits().to_le_bytes());
            }
        }
        hsh.finalize().into()
    }

    fn hash_stage2c_core(stage2b_key: &[u8; 32], plan: &DevelopPlan, core_u: &DevelopUniforms) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s2c_core");
        hsh.update(stage2b_key);
        hsh.update(bytemuck::bytes_of(core_u));
        hsh.update(plan.guided_radius.to_bits().to_le_bytes());
        hsh.update(plan.guided_eps.to_bits().to_le_bytes());
        hsh.update([u8::from(plan.plain_blur), u8::from(plan.llap_active)]);
        hsh.update(plan.llap_sigma_r.to_bits().to_le_bytes());
        hsh.finalize().into()
    }

    #[allow(clippy::too_many_arguments)]
    fn hash_stage4c_pre_finish(
        &self,
        core_key: &[u8; 32],
        flags: StageFlags,
        norm: &EditRecipe,
        stage3: &Stage3Plan,
        orientation: u16,
    ) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s4c_pre_finish");
        hsh.update(core_key);
        hsh.update([
            u8::from(stage3.stage3_active),
            u8::from(flags.has_smoothing),
            u8::from(flags.has_compositor_layers),
            u8::from(flags.has_sharpening),
            u8::from(flags.has_purple_fringe),
            u8::from(flags.has_geometry),
        ]);
        hsh.update(orientation.to_le_bytes());
        if stage3.stage3_active {
            // Hash Stage 3 uniforms with Finish fields zeroed so Vignette/BurnEdges/Grain drags hit this cache!
            let mut u = stage3.uniforms;
            u.fin_frame = [0.0; 4];
            u.fin_vig = [0.0; 4];
            u.fin_cg = [0.0; 4];
            u.fin_grain = [0.0; 4];
            u.burn_strength = [0.0; 4];
            u.burn_low = [0.0; 4];
            u.burn_high = [0.0; 4];
            hsh.update(bytemuck::bytes_of(&u));
            hsh.update(bytemuck::cast_slice(&stage3.tone_lut.data));
            hsh.update(bytemuck::cast_slice(&stage3.color_lut.data));
            for (d, dom, int_bits) in stage3.lut_stack.cache_key() {
                hsh.update(d.as_bytes());
                hsh.update(dom.to_le_bytes());
                hsh.update(int_bits.to_le_bytes());
            }
        }
        if flags.has_smoothing
            && let Some(sm) = norm.smoothing
        {
            hsh.update(sm.amount.to_bits().to_le_bytes());
            hsh.update(sm.texture.to_bits().to_le_bytes());
        }
        if flags.has_compositor_layers || self.mask_overlay.active_layer_index.is_some() {
            hsh.update(self.external_masks_tag.to_le_bytes());
            if let Ok(bytes) = serde_json::to_vec(&norm.effective_mask_layers()) {
                hsh.update(&bytes);
            }
            if let Some(idx) = self.mask_overlay.active_layer_index {
                hsh.update([1u8]);
                hsh.update((idx as u64).to_le_bytes());
                for c in self.mask_overlay.color {
                    hsh.update(c.to_bits().to_le_bytes());
                }
            } else {
                hsh.update([0u8]);
            }
        }
        if flags.has_sharpening
            && let Some(sh) = norm.sharpening
        {
            for v in [sh.amount, sh.radius, sh.threshold, sh.halo_suppression] {
                hsh.update(v.to_bits().to_le_bytes());
            }
        }
        if flags.has_purple_fringe
            && let Some(pf) = norm.purple_fringe
        {
            hsh.update(pf.amount.to_bits().to_le_bytes());
        }
        if flags.has_geometry {
            if let Some(g) = norm.geometry
                && let Ok(bytes) = serde_json::to_vec(&g)
            {
                hsh.update(&bytes);
            }
            if let Some(k) = norm.keystone
                && let Ok(bytes) = serde_json::to_vec(&k)
            {
                hsh.update(&bytes);
            }
        }
        hsh.finalize().into()
    }

    fn release_working(&mut self, wt: WorkingTex) {
        if let WorkingTex::Owned(tex) = wt {
            // Only pool Rgba16Float intermediates; temporary Rgba32Float spatial outputs drop immediately.
            if tex.format() == wgpu::TextureFormat::Rgba16Float {
                self.tex_pool.release(tex);
            }
        }
    }

    fn working_view(&self, wt: &WorkingTex) -> Option<wgpu::TextureView> {
        let loaded = self.active.as_ref()?;
        match wt {
            WorkingTex::Source => Some(loaded.source.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: 0,
                mip_level_count: Some(1),
                ..Default::default()
            })),
            WorkingTex::Cached(slot) => loaded.stage_caches.get_tex(*slot).map(view_of),
            WorkingTex::Owned(tex) => Some(view_of(tex)),
        }
    }

    fn store_in_stage_cache(
        &mut self,
        slot: StageCacheSlot,
        key: [u8; 32],
        dims: (u32, u32),
        wt: WorkingTex,
    ) -> WorkingTex {
        let tex_f16 = match wt {
            WorkingTex::Owned(tex) if tex.format() == wgpu::TextureFormat::Rgba16Float => tex,
            WorkingTex::Owned(tex) => {
                // Convert Rgba32Float spatial/compositor output to half-VRAM Rgba16Float for caching.
                let f16 = self.blit_to_pooled_f16(&tex, dims.0, dims.1, "stage cache f16");
                drop(tex);
                f16
            }
            other => return other,
        };
        if let Some(loaded) = self.active.as_mut() {
            let old = match slot {
                StageCacheSlot::Stage1Lens => loaded.stage_caches.stage1_lens.replace((key, tex_f16)).map(|(_, t)| t),
                StageCacheSlot::Stage2aNrMoire => {
                    loaded.stage_caches.stage2a_nr_moire.replace((key, tex_f16)).map(|(_, t)| t)
                }
                StageCacheSlot::Stage2bPreCore => {
                    loaded.stage_caches.stage2b_pre_core.replace((key, tex_f16)).map(|(_, t)| t)
                }
                StageCacheSlot::Stage2cCore => {
                    loaded.stage_caches.stage2c_core.replace((key, tex_f16)).map(|(_, t)| t)
                }
                StageCacheSlot::Stage4cPreFinish => loaded
                    .stage_caches
                    .stage4c_pre_finish
                    .replace((key, dims, tex_f16))
                    .map(|(_, _, t)| t),
            };
            if let Some(old_tex) = old {
                self.tex_pool.release(old_tex);
            }
            return WorkingTex::Cached(slot);
        }
        WorkingTex::Owned(tex_f16)
    }

    /// Executes the full GPU Stage 1 -> Stage 2A/2B -> Core -> Stage 3 -> Detail -> Geometry -> Finish
    /// pipeline matching `cpu::render_cpu_with_context` instruction-for-instruction, using pooled
    /// `Rgba16Float` intermediates, stage-specific sub-hash caching, and pure-GPU TonalityProtection.
    fn run_extended_gpu(&mut self, recipe: &EditRecipe) -> Option<(wgpu::Texture, u32, u32)> {
        let norm = recipe.normalized();
        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw);
        let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);

        let (src_w, src_h, orientation) = {
            let loaded = self.active.as_ref()?;
            (loaded.width, loaded.height, loaded.orientation)
        };
        let px_count = u64::from(src_w) * u64::from(src_h);
        // Keep steady-state VRAM well below 3 GB even on 100 MP frames (>50 MP caches at most 1 checkpoint).
        let allow_fine_caches = px_count <= 25_000_000;
        let allow_mid_caches = px_count <= 50_000_000;

        let (_, _, _, vendor_lens) = effective_base_characteristics(recipe, self.is_raw);
        let lens_uniforms = if flags.has_pre_lens {
            let lu = OpticsUniforms::for_lens(src_w, src_h, norm.lens.as_ref(), self.dng_optics.as_ref(), vendor_lens);
            lu.is_lens_active().then_some(lu)
        } else {
            None
        };
        let has_pre_lens_active = lens_uniforms.is_some();
        let has_stage2a_active = flags.has_noise_reduction || flags.has_moire;
        let has_stage2b_active = flags.has_dehaze || flags.has_adaptive_tone || flags.has_monochrome_structure;
        let has_any_pre_core = has_pre_lens_active || has_stage2a_active || has_stage2b_active;

        let core_u = plan.uniforms_for_extended_core(flags);
        let stage3 = Stage3Plan::from_recipe_with_source(
            recipe,
            self.lut_resolver.as_deref(),
            flags.stage3_handles_tone_lut(),
            flags.stage3_handles_bw(),
            flags.has_extended_finish,
            self.is_raw,
        );

        let s1_key = self.hash_stage1_lens(src_w, src_h, has_pre_lens_active, lens_uniforms.as_ref());
        let s2a_key = Self::hash_stage2a_nr_moire(&s1_key, flags, &norm);
        let s2b_key = Self::hash_stage2b_pre_core(&s2a_key, flags, &norm);
        let s2c_key = Self::hash_stage2c_core(&s2b_key, &plan, &core_u);
        let s4c_key = self.hash_stage4c_pre_finish(&s2c_key, flags, &norm, &stage3, orientation);

        // Fast-path: check downstream-most cached checkpoints first so Stage 3/4 drags skip upstream stages!
        if stage3.finish_active
            && let Some((cw, ch)) = self
                .active
                .as_ref()
                .and_then(|a| a.stage_caches.stage4c_pre_finish.as_ref())
                .filter(|(k, _, _)| *k == s4c_key)
                .map(|(_, dims, _)| *dims)
        {
            self.stage_cache_stats.stage4c_pre_finish_hits += 1;
            let dst = self
                .tex_pool
                .acquire(&self.device, "ext finish", (cw, ch), wgpu::TextureFormat::Rgba16Float);
            let sv = self.working_view(&WorkingTex::Cached(StageCacheSlot::Stage4cPreFinish))?;
            let dv = view_of(&dst);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_finish_f16(&mut enc, &sv, &dv, cw, ch, &stage3, 1.0);
            self.queue.submit([enc.finish()]);
            return Some((dst, cw, ch));
        }

        let mut cur_w = src_w;
        let mut cur_h = src_h;
        let mut cur = WorkingTex::Source;

        let s2c_hit = self
            .active
            .as_ref()
            .and_then(|a| a.stage_caches.stage2c_core.as_ref())
            .is_some_and(|(k, _)| *k == s2c_key);

        if s2c_hit {
            self.stage_cache_stats.stage2c_core_hits += 1;
            if has_pre_lens_active {
                self.stage_cache_stats.stage1_lens_hits += 1;
            }
            if has_stage2a_active {
                self.stage_cache_stats.stage2a_nr_moire_hits += 1;
            }
            if has_any_pre_core {
                self.stage_cache_stats.stage2b_pre_core_hits += 1;
            }
            cur = WorkingTex::Cached(StageCacheSlot::Stage2cCore);
        } else {
            let s2b_hit = has_any_pre_core
                && self
                    .active
                    .as_ref()
                    .and_then(|a| a.stage_caches.stage2b_pre_core.as_ref())
                    .is_some_and(|(k, _)| *k == s2b_key);

            if s2b_hit {
                self.stage_cache_stats.stage2b_pre_core_hits += 1;
                if has_pre_lens_active {
                    self.stage_cache_stats.stage1_lens_hits += 1;
                }
                if has_stage2a_active {
                    self.stage_cache_stats.stage2a_nr_moire_hits += 1;
                }
                cur = WorkingTex::Cached(StageCacheSlot::Stage2bPreCore);
            } else {
                let s2a_hit = has_stage2a_active
                    && self
                        .active
                        .as_ref()
                        .and_then(|a| a.stage_caches.stage2a_nr_moire.as_ref())
                        .is_some_and(|(k, _)| *k == s2a_key);

                if s2a_hit {
                    self.stage_cache_stats.stage2a_nr_moire_hits += 1;
                    if has_pre_lens_active {
                        self.stage_cache_stats.stage1_lens_hits += 1;
                    }
                    cur = WorkingTex::Cached(StageCacheSlot::Stage2aNrMoire);
                } else {
                    // 1. Pre-tone Lens Correction (DNG + manual).
                    if let Some(lu) = lens_uniforms.as_ref() {
                        let s1_hit = self
                            .active
                            .as_ref()
                            .and_then(|a| a.stage_caches.stage1_lens.as_ref())
                            .is_some_and(|(k, _)| *k == s1_key);
                        if s1_hit {
                            self.stage_cache_stats.stage1_lens_hits += 1;
                            cur = WorkingTex::Cached(StageCacheSlot::Stage1Lens);
                        } else {
                            let src_v = self.working_view(&cur)?;
                            let dst = self.tex_pool.acquire(
                                &self.device,
                                "ext lens",
                                (cur_w, cur_h),
                                wgpu::TextureFormat::Rgba16Float,
                            );
                            let dst_v = view_of(&dst);
                            let mut enc = self.device.create_command_encoder(&Default::default());
                            self.encode_optics_lens_f16(&mut enc, &src_v, &dst_v, cur_w, cur_h, lu);
                            self.queue.submit([enc.finish()]);
                            self.release_working(cur);
                            cur = WorkingTex::Owned(dst);
                            if allow_fine_caches {
                                cur = self.store_in_stage_cache(StageCacheSlot::Stage1Lens, s1_key, (cur_w, cur_h), cur);
                            }
                        }
                    }

                    // 2a. Pre-tone Spatial Passes: NoiseReduction & Moire.
                    let mut ran_2a = false;
                    if flags.has_noise_reduction
                        && let Some(nr) = norm.noise_reduction.as_ref()
                    {
                        let sv = self.working_view(&cur)?;
                        let mut enc = self.device.create_command_encoder(&Default::default());
                        if let Some(next) = self.pipes.spatial.encode_noise_reduction(
                            &self.device,
                            &self.queue,
                            &mut enc,
                            &sv,
                            cur_w,
                            cur_h,
                            nr,
                        ) {
                            self.queue.submit([enc.finish()]);
                            self.release_working(cur);
                            cur = WorkingTex::Owned(next);
                            ran_2a = true;
                        }
                    }
                    if flags.has_moire
                        && let Some(moire) = norm.moire.as_ref()
                    {
                        let sv = self.working_view(&cur)?;
                        let mut enc = self.device.create_command_encoder(&Default::default());
                        let next = self.pipes.spatial.encode_moire(
                            &self.device,
                            &self.queue,
                            &mut enc,
                            &sv,
                            cur_w,
                            cur_h,
                            moire,
                        );
                        self.queue.submit([enc.finish()]);
                        self.release_working(cur);
                        cur = WorkingTex::Owned(next);
                        ran_2a = true;
                    }
                    if ran_2a && allow_fine_caches {
                        cur = self.store_in_stage_cache(StageCacheSlot::Stage2aNrMoire, s2a_key, (cur_w, cur_h), cur);
                    }
                }

                // 2b. Pre-tone Spatial Passes: Dehaze, AdaptiveTone, Monochrome structure.
                if flags.has_dehaze
                    && let Some(dh) = norm.dehaze.as_ref()
                {
                    let sv = self.working_view(&cur)?;
                    let next = self.pipes.spatial.run_dehaze(&self.device, &self.queue, &sv, cur_w, cur_h, dh);
                    self.release_working(cur);
                    cur = WorkingTex::Owned(next);
                }
                if flags.has_adaptive_tone
                    && let Some(at) = norm.adaptive_tone.as_ref()
                {
                    let sv = self.working_view(&cur)?;
                    let mut enc = self.device.create_command_encoder(&Default::default());
                    let next = self.pipes.spatial.encode_adaptive_tone(
                        &self.device,
                        &self.queue,
                        &mut enc,
                        &sv,
                        cur_w,
                        cur_h,
                        at,
                    );
                    self.queue.submit([enc.finish()]);
                    self.release_working(cur);
                    cur = WorkingTex::Owned(next);
                }
                if flags.has_monochrome_structure
                    && let Some(mono) = norm.monochrome.as_ref()
                {
                    let sv = self.working_view(&cur)?;
                    let mut enc = self.device.create_command_encoder(&Default::default());
                    let next = self.pipes.spatial.encode_monochrome_structure(
                        &self.device,
                        &self.queue,
                        &mut enc,
                        &sv,
                        cur_w,
                        cur_h,
                        mono,
                    );
                    self.queue.submit([enc.finish()]);
                    self.release_working(cur);
                    cur = WorkingTex::Owned(next);
                }

                // Cache the pre-core checkpoint (even on 100 MP frames, this single Rgba16Float checkpoint
                // lets Exposure/Curves/LUT drags skip Lens + NR + Moire + Dehaze completely!).
                if has_any_pre_core && matches!(cur, WorkingTex::Owned(_)) {
                    cur = self.store_in_stage_cache(StageCacheSlot::Stage2bPreCore, s2b_key, (cur_w, cur_h), cur);
                }
            }

            // 3. Core Guided/Local-Laplacian Tone/HDR/Clarity/Layers pass.
            let core_out = match cur {
                WorkingTex::Cached(slot) => {
                    self.run_core_on_cached_slot(slot, s2b_key, cur_w, cur_h, &plan, core_u)?
                }
                WorkingTex::Owned(tex) => {
                    let cached = self.store_in_stage_cache(
                        StageCacheSlot::Stage2bPreCore,
                        s2b_key,
                        (cur_w, cur_h),
                        WorkingTex::Owned(tex),
                    );
                    match cached {
                        WorkingTex::Cached(slot) => {
                            self.run_core_on_cached_slot(slot, s2b_key, cur_w, cur_h, &plan, core_u)?
                        }
                        _ => return None,
                    }
                }
                WorkingTex::Source => {
                    let mut enc = self.device.create_command_encoder(&Default::default());
                    self.update_stages(&mut enc, &plan, MomentsQuality::Full);
                    self.queue.submit([enc.finish()]);

                    let out = self.tex_pool.acquire(
                        &self.device,
                        "ext core cached",
                        (cur_w, cur_h),
                        wgpu::TextureFormat::Rgba16Float,
                    );
                    let loaded = self.active.as_ref()?;
                    let mut u = core_u;
                    u.sizes = [
                        cur_w as f32,
                        cur_h as f32,
                        loaded.guided.proxy_size.0 as f32,
                        loaded.guided.proxy_size.1 as f32,
                    ];
                    u.view = [0.0, 0.0, 1.0, 0.0];
                    u.dest = [cur_w as f32, cur_h as f32, 1.0, 1.0];
                    self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

                    let ab_v = view_of(&loaded.guided.textures[2]);
                    let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
                    let out_v = view_of(&out);
                    let bg = bind(
                        &self.device,
                        &self.pipes.export_f16.get_bind_group_layout(0),
                        &[
                            (0, self.uniforms_buf.as_entire_binding()),
                            (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                            (2, wgpu::BindingResource::TextureView(&ab_v)),
                            (3, wgpu::BindingResource::TextureView(&llap_v)),
                            (4, wgpu::BindingResource::TextureView(&out_v)),
                        ],
                    );
                    let mut enc2 = self.device.create_command_encoder(&Default::default());
                    {
                        let mut pass = enc2.begin_compute_pass(&Default::default());
                        pass.set_pipeline(&self.pipes.export_f16);
                        pass.set_bind_group(0, &bg, &[]);
                        let (fgx, fgy) = groups(cur_w, cur_h);
                        pass.dispatch_workgroups(fgx, fgy, 1);
                    }
                    self.queue.submit([enc2.finish()]);
                    out
                }
            };
            cur = WorkingTex::Owned(core_out);

            let has_downstream = stage3.stage3_active
                || flags.has_smoothing
                || flags.has_compositor_layers
                || self.mask_overlay.active_layer_index.is_some()
                || flags.has_sharpening
                || flags.has_purple_fringe
                || flags.has_geometry
                || orientation != 1
                || stage3.finish_active;
            // Cache Core output when budget allows (<= 50 MP, or > 50 MP when no pre-core checkpoint is held).
            if has_downstream && (allow_mid_caches || !has_any_pre_core) {
                cur = self.store_in_stage_cache(StageCacheSlot::Stage2cCore, s2c_key, (cur_w, cur_h), cur);
            }
        }

        // 4. Stage 3 Pointwise (Base, ToneLut1024, ColorLut361, ColorBalance, Protection, LutStack, Toning).
        if stage3.stage3_active {
            let next = self.tex_pool.acquire(
                &self.device,
                "ext stage3",
                (cur_w, cur_h),
                wgpu::TextureFormat::Rgba16Float,
            );
            let sv = self.working_view(&cur)?;
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_stage3_f16(&mut enc, &sv, &dv, cur_w, cur_h, &stage3);
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }

        // 4b. Global 3-Band Skin Smoothing + Unlimited-Layer Compositor (upright EXIF-oriented space).
        let mut remaining_orientation = orientation;
        if remaining_orientation != 1
            && (flags.has_compositor_layers || self.mask_overlay.active_layer_index.is_some())
        {
            let (gu, out_w, out_h) = OpticsUniforms::for_geometry(cur_w, cur_h, remaining_orientation, None, None);
            let next = self.tex_pool.acquire(
                &self.device,
                "ext pre-layer orient",
                (out_w, out_h),
                wgpu::TextureFormat::Rgba16Float,
            );
            let sv = self.working_view(&cur)?;
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_optics_geom_f16(&mut enc, &sv, &dv, out_w, out_h, &gu);
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
            cur_w = out_w;
            cur_h = out_h;
            remaining_orientation = 1;
        }
        if flags.has_smoothing
            && let Some(sm) = norm.smoothing
        {
            let next = match &cur {
                WorkingTex::Source => {
                    let loaded = self.active.as_ref()?;
                    self.retouch_gpu
                        .apply_smoothing(&self.device, &self.queue, &loaded.source, cur_w, cur_h, sm)
                }
                WorkingTex::Cached(slot) => {
                    let loaded = self.active.as_ref()?;
                    let tex_ref = loaded.stage_caches.get_tex(*slot)?;
                    self.retouch_gpu
                        .apply_smoothing(&self.device, &self.queue, tex_ref, cur_w, cur_h, sm)
                }
                WorkingTex::Owned(tex) => {
                    self.retouch_gpu
                        .apply_smoothing(&self.device, &self.queue, tex, cur_w, cur_h, sm)
                }
            };
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }
        if flags.has_compositor_layers || self.mask_overlay.active_layer_index.is_some() {
            let mask_layers = norm.effective_mask_layers();
            if !mask_layers.is_empty() {
                let base_px = match &cur {
                    WorkingTex::Source => {
                        let loaded = self.active.as_ref()?;
                        self.readback_texture_rgba_f32(&loaded.source, cur_w, cur_h)
                    }
                    WorkingTex::Cached(slot) => {
                        let loaded = self.active.as_ref()?;
                        let tex_ref = loaded.stage_caches.get_tex(*slot)?;
                        self.readback_texture_rgba_f32(tex_ref, cur_w, cur_h)
                    }
                    WorkingTex::Owned(tex) => self.readback_texture_rgba_f32(tex, cur_w, cur_h),
                };
                if let Some(base_px) = base_px {
                    let (layered_tex, _) = self.compositor.composite_layers(
                        &self.device,
                        &self.queue,
                        &base_px,
                        None,
                        cur_w,
                        cur_h,
                        self.source_tag,
                        &mask_layers,
                        self.external_masks.as_deref(),
                        self.active_layer_index,
                        self.mask_overlay,
                    );
                    self.release_working(cur);
                    cur = WorkingTex::Owned(layered_tex);
                }
            }
        }

        // 5. Post-pointwise Detail Passes (Sharpening, PurpleFringe).
        if flags.has_sharpening
            && let Some(sh) = norm.sharpening.as_ref()
        {
            let sv = self.working_view(&cur)?;
            let mut enc = self.device.create_command_encoder(&Default::default());
            let next = self.pipes.spatial.encode_sharpening(
                &self.device,
                &self.queue,
                &mut enc,
                &sv,
                cur_w,
                cur_h,
                sh,
            );
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }
        if flags.has_purple_fringe
            && let Some(pf) = norm.purple_fringe.as_ref()
        {
            let sv = self.working_view(&cur)?;
            let mut enc = self.device.create_command_encoder(&Default::default());
            let next = self.pipes.spatial.encode_purple_fringe(
                &self.device,
                &self.queue,
                &mut enc,
                &sv,
                cur_w,
                cur_h,
                pf,
            );
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }

        // 6. Stage 1 Geometry & remaining EXIF Orientation.
        if flags.has_geometry || remaining_orientation != 1 {
            let (gu, out_w, out_h) = OpticsUniforms::for_geometry(
                cur_w,
                cur_h,
                remaining_orientation,
                norm.geometry.as_ref(),
                norm.keystone.as_ref(),
            );
            let next = self.tex_pool.acquire(
                &self.device,
                "ext geom",
                (out_w, out_h),
                wgpu::TextureFormat::Rgba16Float,
            );
            let sv = self.working_view(&cur)?;
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_optics_geom_f16(&mut enc, &sv, &dv, out_w, out_h, &gu);
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
            cur_w = out_w;
            cur_h = out_h;
        }

        // 7. Finish Pass on final output frame (VignetteFull, BurnEdges, 4-Style GrainFull).
        if stage3.finish_active {
            if allow_fine_caches && matches!(cur, WorkingTex::Owned(_)) {
                cur = self.store_in_stage_cache(StageCacheSlot::Stage4cPreFinish, s4c_key, (cur_w, cur_h), cur);
            }
            let next = self.tex_pool.acquire(
                &self.device,
                "ext finish",
                (cur_w, cur_h),
                wgpu::TextureFormat::Rgba16Float,
            );
            let sv = self.working_view(&cur)?;
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_finish_f16(&mut enc, &sv, &dv, cur_w, cur_h, &stage3, 1.0);
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }

        // Materialize an owned Rgba16Float texture for the caller (`ExtendedCache` or `export_tiled`).
        let final_tex = match cur {
            WorkingTex::Owned(tex) if tex.format() == wgpu::TextureFormat::Rgba16Float => tex,
            WorkingTex::Owned(tex) => {
                let f16 = self.blit_to_pooled_f16(&tex, cur_w, cur_h, "ext final f16");
                drop(tex);
                f16
            }
            WorkingTex::Cached(slot) => {
                let dst = self.tex_pool.acquire(
                    &self.device,
                    "ext final copy",
                    (cur_w, cur_h),
                    wgpu::TextureFormat::Rgba16Float,
                );
                let sv = self.working_view(&WorkingTex::Cached(slot))?;
                let dv = view_of(&dst);
                let mut enc = self.device.create_command_encoder(&Default::default());
                self.encode_blit_f16(&mut enc, &sv, &dv, cur_w, cur_h);
                self.queue.submit([enc.finish()]);
                dst
            }
            WorkingTex::Source => {
                let dst = self.tex_pool.acquire(
                    &self.device,
                    "ext final src copy",
                    (cur_w, cur_h),
                    wgpu::TextureFormat::Rgba16Float,
                );
                let sv = self.working_view(&WorkingTex::Source)?;
                let dv = view_of(&dst);
                let mut enc = self.device.create_command_encoder(&Default::default());
                self.encode_blit_f16(&mut enc, &sv, &dv, cur_w, cur_h);
                self.queue.submit([enc.finish()]);
                dst
            }
        };

        Some((final_tex, cur_w, cur_h))
    }

    fn extended_recipe_hash(&self, recipe: &EditRecipe) -> String {
        let wb_key = self.as_shot_wb.map(|(k, t)| (k.to_bits(), t.to_bits()));
        format!(
            "{}:{}:{:?}:{:?}:{:?}",
            recipe.content_hash(),
            u8::from(self.is_raw),
            wb_key,
            self.mask_overlay.active_layer_index,
            self.mask_overlay.color.map(f32::to_bits),
        )
    }

    fn ensure_extended_cache(&mut self, recipe: &EditRecipe) -> bool {
        let recipe_hash = self.extended_recipe_hash(recipe);
        let need_rebuild = self
            .active
            .as_ref()
            .and_then(|a| a.extended_cache.as_ref())
            .is_none_or(|c| c.recipe_hash != recipe_hash);
        if need_rebuild {
            // Recycle the previous output texture into the pool BEFORE running `run_extended_gpu`
            // so slider drags ping-pong with ZERO new texture allocations!
            if let Some(prev) = self.active.as_mut().and_then(|a| a.extended_cache.take()) {
                self.tex_pool.release(prev.texture);
            }
            if let Some((tex, ow, oh)) = self.run_extended_gpu(recipe)
                && let Some(loaded) = self.active.as_mut()
            {
                loaded.extended_cache = Some(ExtendedCache {
                    recipe_hash,
                    out_size: (ow, oh),
                    texture: tex,
                    view_binds: Vec::new(),
                });
            }
        }
        need_rebuild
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
        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw);
        let pipe_idx = self.ensure_view_pipeline(format);

        if flags.uses_extended_pipeline() || self.mask_overlay.active_layer_index.is_some() {
            let need_rebuild = self.ensure_extended_cache(recipe);
            let loaded = self.active.as_mut().expect("active checked");
            loaded.use_extended_view = true;
            if let Some(ext) = loaded.extended_cache.as_mut() {
                let (vw, vh) = (viewport_px.0.max(1) as f32, viewport_px.1.max(1) as f32);
                let (dw, dh) = (ext.out_size.0 as f32, ext.out_size.1 as f32);
                let (origin, scale) = match view {
                    DevelopView::Fit => {
                        let scale = (dw / vw).max(dh / vh);
                        ([-(vw * scale - dw) * 0.5, -(vh * scale - dh) * 0.5], scale)
                    }
                    DevelopView::Rect { rect, .. } => {
                        let scale = dw / rect[2].max(1e-3);
                        ([-rect[0] * scale, -rect[1] * scale], scale)
                    }
                };
                let u = DevelopUniforms {
                    sizes: [dw, dh, 1.0, 1.0],
                    view: [origin[0], origin[1], scale, 0.0],
                    dest: [vw, vh, 2.0, 1.0],
                    ..Default::default()
                };
                self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

                if !ext.view_binds.iter().any(|(f, _)| *f == format) {
                    let ext_v = view_of(&ext.texture);
                    let ab_v = view_of(&loaded.guided.textures[2]);
                    let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
                    let bg = bind(
                        &self.device,
                        &self.view_pipelines[pipe_idx].1.get_bind_group_layout(0),
                        &[
                            (0, self.uniforms_buf.as_entire_binding()),
                            (1, wgpu::BindingResource::TextureView(&ext_v)),
                            (2, wgpu::BindingResource::Sampler(&self.pipes.sampler)),
                            (3, wgpu::BindingResource::TextureView(&ab_v)),
                            (4, wgpu::BindingResource::TextureView(&llap_v)),
                        ],
                    );
                    ext.view_binds.push((format, bg));
                }
            }
            return PrepareStats {
                rebuilt_moments: need_rebuild,
                rebuilt_guided: need_rebuild,
                rebuilt_llap: false,
                moments_quality: quality,
            };
        }

        let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop prepare"),
        });
        let stats = self.update_stages(&mut enc, &plan, quality);
        if stats.rebuilt_moments || stats.rebuilt_guided || stats.rebuilt_llap {
            self.queue.submit([enc.finish()]);
        }

        let loaded = self.active.as_mut().expect("active checked");
        loaded.use_extended_view = false;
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
        let bg = if loaded.use_extended_view {
            loaded
                .extended_cache
                .as_ref()
                .and_then(|ext| ext.view_binds.iter().find(|(f, _)| *f == format).map(|(_, b)| b))
        } else {
            loaded.view_binds.iter().find(|(f, _)| *f == format).map(|(_, b)| b)
        };
        let Some(bg) = bg else { return };
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Computes a 256-bin R/G/B/Luma histogram on the GPU over the proxy level
    /// (or over the post-Stage-1..7 `extended_cache` texture when Stage 1–6 tools are active;
    /// workgroup-privatised atomics; reads back only 4 KiB).
    pub fn compute_histogram(&mut self, recipe: &EditRecipe) -> Option<Histogram> {
        let _ = self.active.as_ref()?;
        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw);

        if flags.uses_extended_pipeline() || self.mask_overlay.active_layer_index.is_some() {
            self.ensure_extended_cache(recipe);
            let loaded = self.active.as_ref()?;
            let ext = loaded.extended_cache.as_ref()?;
            let (ew, eh) = ext.out_size;
            let hist_level = choose_proxy_level(ew, eh);
            let stride = 1u32 << hist_level;
            let (sw, sh) = (ew.div_ceil(stride).max(1), eh.div_ceil(stride).max(1));
            let cfg: [u32; 4] = [stride, sw, sh, 0];
            self.queue.write_buffer(&self.hist_linear_u_buf, 0, bytemuck::bytes_of(&cfg));

            let ext_v = view_of(&ext.texture);
            let bg = bind(
                &self.device,
                &self.pipes.histogram_linear.get_bind_group_layout(0),
                &[
                    (1, wgpu::BindingResource::TextureView(&ext_v)),
                    (4, self.hist_buf.as_entire_binding()),
                    (5, self.hist_linear_u_buf.as_entire_binding()),
                ],
            );
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop histogram linear"),
            });
            enc.clear_buffer(&self.hist_buf, 0, None);
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop histogram linear"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.histogram_linear);
                pass.set_bind_group(0, &bg, &[]);
                let (gx, gy) = groups(sw, sh);
                pass.dispatch_workgroups(gx, gy, 1);
            }
            enc.copy_buffer_to_buffer(&self.hist_buf, 0, &self.hist_read, 0, 1024 * 4);
            self.queue.submit([enc.finish()]);
        } else {
            let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);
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
        }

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
    /// Always uses [`MomentsQuality::Full`] and respects EXIF orientation (`1..=8`)
    /// plus all Stage 1–3 tools.
    pub fn export_tiled(&mut self, recipe: &EditRecipe) -> Option<(TileImage, ExportStats)> {
        let (width, height) = self.image_size()?;
        let started = Instant::now();

        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw);
        if flags.uses_extended_pipeline() {
            let (tex, out_w, out_h) = self.run_extended_gpu(recipe)?;
            let pixels = self.readback_texture_rgba_f32(&tex, out_w, out_h)?;
            self.tex_pool.release(tex);
            let out = TileImage::from_rgba_f32(out_w, out_h, &pixels);
            let tiles = out.tile_count() as u32;
            return Some((out, ExportStats { tiles, tile_size: TILE_SIZE, wall_ms: started.elapsed().as_secs_f64() * 1000.0 }));
        }

        let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);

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
        let orientation = loaded.orientation;
        let (out_w, out_h) = GeometryMath::exif_oriented_size(width, height, orientation);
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

        let mut out = TileImage::new(out_w, out_h);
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
                u.dest = [TILE_SIZE as f32, TILE_SIZE as f32, 1.0, f32::from(orientation)];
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
        let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);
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
        let target_size = (size.0.max(1), size.1.max(1));
        let stats = self.prepare_view(format, target_size, view, recipe, quality);
        if self.offscreen_target.as_ref().is_none_or(|(sz, _)| *sz != target_size) {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("develop offscreen"),
                size: wgpu::Extent3d { width: target_size.0, height: target_size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.offscreen_target = Some((target_size, tex));
        }
        let tv = view_of(&self.offscreen_target.as_ref().expect("offscreen target allocated").1);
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
        validate_wgsl("optics", crate::optics::OPTICS_WGSL);
        validate_wgsl("spatial", crate::spatial::SPATIAL_WGSL);
        validate_wgsl("pointwise", crate::pointwise::POINTWISE_WGSL);
        validate_wgsl("brush", include_str!("shaders/brush.wgsl"));
        validate_wgsl("masks", crate::masks::MASKS_WGSL);
        validate_wgsl("retouch", include_str!("shaders/retouch.wgsl"));
        validate_wgsl("compositor", crate::compositor::COMPOSITOR_WGSL);
        validate_wgsl("view", &format!("{COMMON_WGSL}\n{VIEW_WGSL}"));
        validate_wgsl("export", &format!("{COMMON_WGSL}\n{EXPORT_WGSL}"));
        validate_wgsl("export_f16", &with_rgba16f_storage(&format!("{COMMON_WGSL}\n{EXPORT_WGSL}")));
        validate_wgsl("optics_f16", &with_rgba16f_storage(OPTICS_WGSL));
        validate_wgsl("pointwise_f16", &with_rgba16f_storage(POINTWISE_WGSL));
        validate_wgsl("blit_f16", BLIT_F16_WGSL);
        validate_wgsl("tonality_reduce", TONALITY_REDUCE_WGSL);
        validate_wgsl("histogram", &format!("{COMMON_WGSL}\n{HISTOGRAM_WGSL}"));
    }

    #[test]
    fn texture_pool_stage_caches_and_pure_gpu_tonality_extremes() {
        let gpu = match mirume_gpu::GpuContext::new_headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU adapter, skipping pool/cache test: {e}");
                return;
            }
        };
        let (w, h) = (160u32, 128u32);
        let src = crate::cpu::generate_synthetic_target(w, h);
        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba_f32(w, h, &src, 1);

        let mut recipe = EditRecipe {
            lens: Some(crate::recipe::LensCorrection {
                distortion: 8.0,
                red_cyan: -3.0,
                blue_yellow: 2.0,
                light_falloff: 10.0,
            }),
            noise_reduction: Some(crate::recipe::NoiseReduction {
                luminance: Some(35.0),
                color: Some(25.0),
                detail: Some(50.0),
            }),
            moire: Some(crate::recipe::Moire { amount: Some(20.0) }),
            exposure: Some(crate::recipe::Exposure {
                exposure: 0.2,
                contrast: 10.0,
                brightness: 0.0,
                saturation: 5.0,
            }),
            color_balance: Some(crate::recipe::ColorBalance {
                shadows: crate::recipe::ColorBalanceZone::new(220.0, 20.0, 0.0, 0.0),
                ..Default::default()
            }),
            protection: Some(crate::recipe::TonalityProtection::new(50.0, 60.0)),
            ..Default::default()
        };
        recipe.set_vignette_full(Some(crate::recipe::VignetteFull {
            amount: -35.0,
            midpoint: 45.0,
            roundness: 25.0,
            feather: 55.0,
            center_x: 5.0,
            center_y: -5.0,
        }));

        let fmt = wgpu::TextureFormat::Rgba16Float;

        // Frame 1: cold build populates Stage 1, Stage 2a, Stage 2b, Stage 2c, Stage 4c caches.
        engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        // Frame 2: drag Stage 3 ColorBalance once to warm ping-pong pool slot.
        recipe.color_balance.as_mut().unwrap().shadows.amount = 25.0;
        engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        let pool_warm = engine.texture_pool_stats();
        let cache_warm = engine.stage_cache_stats();
        assert!(cache_warm.stage2c_core_hits >= 1, "Stage 3 drag must hit Core cache: {cache_warm:?}");
        assert!(cache_warm.stage1_lens_hits >= 1, "Stage 3 drag must skip Stage 1 Lens: {cache_warm:?}");
        assert!(cache_warm.stage2a_nr_moire_hits >= 1, "Stage 3 drag must skip Stage 2a NR/Moire: {cache_warm:?}");

        // Frames 3..7: repeated Stage 3 (ColorBalance + TonalityProtection) drags must allocate ZERO new textures!
        for step in 0..5 {
            recipe.color_balance.as_mut().unwrap().shadows.amount = 30.0 + step as f64 * 4.0;
            engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        }
        let pool_after_s3 = engine.texture_pool_stats();
        let cache_after_s3 = engine.stage_cache_stats();
        assert_eq!(
            pool_after_s3.allocations, pool_warm.allocations,
            "steady-state Stage 3 drags must allocate 0 new textures: {pool_warm:?} -> {pool_after_s3:?}"
        );
        assert!(pool_after_s3.reuses > pool_warm.reuses, "texture pool must actively reuse intermediates");
        assert_eq!(cache_after_s3.stage2c_core_hits, cache_warm.stage2c_core_hits + 5);

        // Dragging Vignette (Finish stage) must hit Stage 4c pre-finish cache and allocate 0 new textures!
        let before_vig = engine.stage_cache_stats();
        for step in 0..4 {
            recipe.set_vignette_full(Some(crate::recipe::VignetteFull {
                amount: -40.0 - step as f64 * 5.0,
                midpoint: 45.0,
                roundness: 25.0,
                feather: 55.0,
                center_x: 5.0,
                center_y: -5.0,
            }));
            engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        }
        let after_vig = engine.stage_cache_stats();
        let pool_after_vig = engine.texture_pool_stats();
        assert_eq!(after_vig.stage4c_pre_finish_hits, before_vig.stage4c_pre_finish_hits + 4);
        assert_eq!(pool_after_vig.allocations, pool_after_s3.allocations);

        // Dragging Exposure must skip Stage 1 Lens + Stage 2a NR/Moire via Stage 2a cache
        // (and allocate 0 new textures on steady-state Exposure drags)!
        recipe.exposure.as_mut().unwrap().exposure = 0.3;
        engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        let pool_before_exp = engine.texture_pool_stats();
        let before_exp = engine.stage_cache_stats();
        for step in 0..3 {
            recipe.exposure.as_mut().unwrap().exposure = 0.45 + step as f64 * 0.15;
            engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        }
        let after_exp = engine.stage_cache_stats();
        let pool_after_exp = engine.texture_pool_stats();
        assert_eq!(after_exp.stage1_lens_hits, before_exp.stage1_lens_hits + 3);
        assert_eq!(after_exp.stage2a_nr_moire_hits, before_exp.stage2a_nr_moire_hits + 3);
        assert_eq!(
            pool_after_exp.allocations, pool_before_exp.allocations,
            "steady-state Exposure drags must allocate 0 new textures"
        );

        // Verify extended_cache output uses Rgba16Float (8 bytes/px, halving VRAM vs Rgba32Float).
        let ext_fmt = engine.active.as_ref().unwrap().extended_cache.as_ref().unwrap().texture.format();
        assert_eq!(ext_fmt, wgpu::TextureFormat::Rgba16Float);
    }
}
