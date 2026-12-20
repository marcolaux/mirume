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
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;
use mirume_raw::{DngFixVignetteRadial, DngWarpRectilinear};
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::base_curve::BaseLut;
use crate::compositor::{CompositorStats, LayerCompositor, MaskOverlayConfig};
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
use crate::spatial::{ChromaNoiseModel, NoiseModel, SpatialCacheStats, SpatialGpuPass};
use crate::tiles::{RgbaTile, TILE_SIZE, TileImage};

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
    pub stage3b_pre_compositor_hits: u64,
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
        if tex.mip_level_count() != 1
            || !usage.contains(wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING)
        {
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
    mip_levels: u32,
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
    Stage3bPreCompositor,
    Stage4cPreFinish,
}

#[derive(Default)]
struct ExtendedStageCaches {
    stage1_lens: Option<([u8; 32], wgpu::Texture)>,
    stage2a_nr_moire: Option<([u8; 32], wgpu::Texture)>,
    stage2b_pre_core: Option<([u8; 32], wgpu::Texture)>,
    stage2c_core: Option<([u8; 32], wgpu::Texture)>,
    stage3b_pre_compositor: Option<([u8; 32], (u32, u32), wgpu::Texture)>,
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
            StageCacheSlot::Stage3bPreCompositor => self.stage3b_pre_compositor.as_ref().map(|(_, _, t)| t),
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
        if let Some((_, _, t)) = self.stage3b_pre_compositor.take() {
            pool.release(t);
        }
        if let Some((_, _, t)) = self.stage4c_pre_finish.take() {
            pool.release(t);
        }
        self.ext_core = None;
    }

    fn invalidate_from_stage3(&mut self, pool: &mut TexturePool) {
        if let Some((_, _, t)) = self.stage3b_pre_compositor.take() {
            pool.release(t);
        }
        if let Some((_, _, t)) = self.stage4c_pre_finish.take() {
            pool.release(t);
        }
    }

    fn invalidate_post_compositor(&mut self, pool: &mut TexturePool) {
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

struct AsyncHistSlot {
    buffer: wgpu::Buffer,
    mapping: bool,
    ready: Arc<AtomicBool>,
    ok: Arc<AtomicBool>,
    tag: u64,
}

fn make_async_hist_slot(device: &wgpu::Device, label: &str) -> AsyncHistSlot {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: 1024 * 4,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    AsyncHistSlot {
        buffer,
        mapping: false,
        ready: Arc::new(AtomicBool::new(false)),
        ok: Arc::new(AtomicBool::new(false)),
        tag: 0,
    }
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
    base_lut_buf: wgpu::Buffer,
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
    hist_async_slots: [AsyncHistSlot; 2],
    hist_async_next: usize,
    hist_linear_u_buf: wgpu::Buffer,
    dng_optics: Option<DngOptics>,
    lut_resolver: Option<Arc<dyn LutResolver>>,
    is_raw: bool,
    monochrome_sensor: bool,
    as_shot_wb: Option<(f64, f64)>,
    base_curve: Option<BaseLut>,
    compositor: LayerCompositor,
    retouch_gpu: RetouchGpuProcessor,
    external_masks: Option<Arc<ExternalMaskProvider>>,
    external_masks_tag: u64,
    active_layer_index: Option<usize>,
    mask_overlay: MaskOverlayConfig,
    source_tag: u64,
    tex_pool: TexturePool,
    stage_cache_stats: StageCacheStats,
    last_compositor_stats: Option<CompositorStats>,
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
        let base_lut_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop base curve"),
            size: (crate::base_curve::BASE_LUT_LEN * 4) as u64,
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
        let hist_async_slots = [
            make_async_hist_slot(&device, "develop histogram async 0"),
            make_async_hist_slot(&device, "develop histogram async 1"),
        ];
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
            base_lut_buf,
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
            hist_async_slots,
            hist_async_next: 0,
            hist_linear_u_buf,
            dng_optics: None,
            lut_resolver: None,
            is_raw: false,
            monochrome_sensor: false,
            as_shot_wb: None,
            base_curve: None,
            compositor,
            retouch_gpu,
            external_masks: None,
            external_masks_tag: 0,
            active_layer_index: None,
            mask_overlay: MaskOverlayConfig::default(),
            source_tag: 0,
            tex_pool: TexturePool::default(),
            stage_cache_stats: StageCacheStats::default(),
            last_compositor_stats: None,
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

    /// Returns telemetry for spatial measurement caches (NR noise models & Dehaze airlight).
    pub fn spatial_cache_stats(&self) -> SpatialCacheStats {
        self.pipes.spatial.cache_stats()
    }

    /// Returns the most recently cached host-readable `(NoiseModel, ChromaNoiseModel)`.
    pub fn cached_nr_models(&self) -> (Option<NoiseModel>, Option<ChromaNoiseModel>) {
        self.pipes.spatial.cached_nr_models()
    }

    /// Returns telemetry from the most recent [`LayerCompositor`] execution, if any.
    pub fn last_compositor_stats(&self) -> Option<&CompositorStats> {
        self.last_compositor_stats.as_ref()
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

    /// Marks the loaded source as a monochrome sensor's RAW, which gets no
    /// default noise reduction ([`crate::params::effective_noise_reduction`]).
    pub fn set_monochrome_sensor(&mut self, monochrome_sensor: bool) {
        if self.monochrome_sensor != monochrome_sensor {
            self.monochrome_sensor = monochrome_sensor;
            if let Some(a) = self.active.as_mut() {
                if let Some(prev) = a.extended_cache.take() {
                    self.tex_pool.release(prev.texture);
                }
                a.stage_caches.clear_into_pool(&mut self.tex_pool);
            }
        }
    }

    /// Sets the source's own base curve (a DNG profile's `ProfileToneCurve`,
    /// [`crate::base_curve::from_profile_points`]), used in place of the
    /// default one wherever the base curve is on. `None` for the default.
    pub fn set_base_curve(&mut self, curve: Option<BaseLut>) {
        let same = match (&self.base_curve, &curve) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a[..] == b[..],
            _ => false,
        };
        if !same {
            self.base_curve = curve;
            if let Some(a) = self.active.as_mut() {
                if let Some(prev) = a.extended_cache.take() {
                    self.tex_pool.release(prev.texture);
                }
                a.stage_caches.clear_into_pool(&mut self.tex_pool);
            }
        }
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
            a.stage_caches.invalidate_post_compositor(&mut self.tex_pool);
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
                a.stage_caches.invalidate_post_compositor(&mut self.tex_pool);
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
        self.pipes.spatial.clear_caches();
        self.offscreen_target = None;
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
    }

    /// Uploads a scene-linear `Rgba32Float` image into `Rgba16Float` with GPU mips.
    pub fn load_rgba_f32(&mut self, width: u32, height: u32, pixels: &[[f32; 4]], orientation: u16) {
        assert_eq!(pixels.len(), width as usize * height as usize);
        let mut f16_data = vec![0u16; pixels.len() * 4];
        f16_data
            .par_chunks_mut(4096)
            .enumerate()
            .for_each(|(chunk_idx, dst_chunk)| {
                let px_start = chunk_idx * 1024;
                let px_count = dst_chunk.len() / 4;
                let src_slice = &pixels[px_start..px_start + px_count];
                for (p, dst) in src_slice.iter().zip(dst_chunk.as_chunks_mut::<4>().0.iter_mut()) {
                    dst[0] = f32_to_f16(p[0]);
                    dst[1] = f32_to_f16(p[1]);
                    dst[2] = f32_to_f16(p[2]);
                    dst[3] = f32_to_f16(p[3]);
                }
            });
        self.load_rgba16f_bytes(width, height, bytemuck::cast_slice(&f16_data), orientation);
    }

    /// Uploads an 8-bit sRGB RGBA image (decoded preview / JPEG) into linear `Rgba16Float` with mips
    /// via a hardware `Rgba8UnormSrgb` upload + GPU `blit_f16` compute pass (zero CPU `powf` loop).
    pub fn load_rgba8_srgb(&mut self, width: u32, height: u32, rgba: &[u8], orientation: u16) {
        assert_eq!(rgba.len(), width as usize * height as usize * 4);
        let staging = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("develop srgb8 upload"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &staging,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.load_from_rgba8_srgb_texture(&staging, width, height, orientation);
    }

    /// Zero-CPU-copy load from an existing GPU `Rgba8UnormSrgb` texture (hardware sRGB -> linear
    /// decode inside a single GPU compute pass + mipmap generation).
    pub fn load_from_rgba8_srgb_texture(
        &mut self,
        src_tex: &wgpu::Texture,
        width: u32,
        height: u32,
        orientation: u16,
    ) {
        let mut loaded = self.alloc_image(width, height, orientation);
        let src_v = src_tex.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let dst_v = loaded.source.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop srgb8->f16+mips"),
        });
        self.encode_blit_f16(&mut enc, &src_v, &dst_v, width, height);
        self.encode_mips(&mut enc, &loaded);
        self.queue.submit([enc.finish()]);
        loaded.moments_cache = None;
        loaded.guided_cache = None;
        loaded.llap_cache = None;
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
        self.replace_active_image(loaded);
    }

    /// Zero-CPU-copy load from an existing GPU `Rgba16Float` texture (e.g. `mirume-raw`
    /// output or decoded video frame).
    ///
    /// Automatically reuses the active `source`, mip chain, guided-filter, and Local
    /// Laplacian textures in-place whenever `(width, height)` matches the currently loaded
    /// image (avoiding ~25 GPU texture reallocations per video frame or burst still).
    pub fn load_from_rgba16f_texture(
        &mut self,
        src_tex: &wgpu::Texture,
        width: u32,
        height: u32,
        orientation: u16,
    ) {
        self.reload_rgba16f_texture_in_place(src_tex, width, height, orientation);
    }

    /// Reuses existing `source`, mip, guided-filter, and Local Laplacian GPU textures in-place
    /// when `(width, height)` matches the active image, falling back to fresh allocation only
    /// on first load or resolution change.
    pub fn reload_rgba16f_texture_in_place(
        &mut self,
        src_tex: &wgpu::Texture,
        width: u32,
        height: u32,
        orientation: u16,
    ) {
        let clamped_orient = orientation.clamp(1, 8);
        let reuse_in_place = self
            .active
            .as_ref()
            .is_some_and(|a| a.width == width && a.height == height);

        if reuse_in_place {
            let mut loaded = self.active.take().expect("active checked");
            loaded.orientation = clamped_orient;
            if let Some(prev) = loaded.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            loaded.stage_caches.clear_into_pool(&mut self.tex_pool);
            loaded.moments_cache = None;
            loaded.guided_cache = None;
            loaded.llap_cache = None;
            loaded.use_extended_view = false;

            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop reload copy+mips"),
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

            self.pipes.spatial.clear_caches();
            self.source_tag = self.source_tag.wrapping_add(1);
            self.compositor.invalidate_cache();
            self.active = Some(loaded);
            return;
        }

        let mut loaded = self.alloc_image(width, height, clamped_orient);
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
        let clamped_orient = orientation.clamp(1, 8);
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();

        let reuse_in_place = self
            .active
            .as_ref()
            .is_some_and(|a| a.width == width && a.height == height);
        if reuse_in_place {
            let mut loaded = self.active.take().expect("active checked");
            loaded.orientation = clamped_orient;
            if let Some(prev) = loaded.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            loaded.stage_caches.clear_into_pool(&mut self.tex_pool);
            loaded.moments_cache = None;
            loaded.guided_cache = None;
            loaded.llap_cache = None;
            loaded.use_extended_view = false;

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
                label: Some("develop reload mips"),
            });
            self.encode_mips(&mut enc, &loaded);
            self.queue.submit([enc.finish()]);
            self.pipes.spatial.clear_caches();
            self.active = Some(loaded);
            return;
        }

        let loaded = self.alloc_image(width, height, clamped_orient);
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
        self.pipes.spatial.clear_caches();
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

    fn encode_texture_mips(
        &self,
        enc: &mut wgpu::CommandEncoder,
        tex: &wgpu::Texture,
        width: u32,
        height: u32,
        mip_levels: u32,
    ) {
        if mip_levels <= 1 {
            return;
        }
        let views: Vec<wgpu::TextureView> = (0..mip_levels)
            .map(|l| {
                tex.create_view(&wgpu::TextureViewDescriptor {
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
        for l in 1..mip_levels {
            let bg = bind(
                &self.device,
                &self.pipes.mip.get_bind_group_layout(0),
                &[
                    (0, wgpu::BindingResource::TextureView(&views[l as usize - 1])),
                    (1, wgpu::BindingResource::TextureView(&views[l as usize])),
                ],
            );
            pass.set_bind_group(0, &bg, &[]);
            let (w, h) = mip_size(width, height, l);
            let (gx, gy) = groups(w, h);
            pass.dispatch_workgroups(gx, gy, 1);
        }
    }

    fn encode_mips(&self, enc: &mut wgpu::CommandEncoder, loaded: &LoadedImage) {
        self.encode_texture_mips(enc, &loaded.source, loaded.width, loaded.height, loaded.mip_levels);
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
        if w == 0 || h == 0 {
            return Some(Vec::new());
        }
        let unpadded = w * bpp;
        let row_bytes = unpadded.div_ceil(256) * 256;
        // Double-buffered horizontal strip readback capped at ~64 MiB per staging buffer
        // so large 60–100 MP exports overlap GPU copy with multi-core CPU f16->f32 decode
        // and avoid single 480–960 MB staging allocations.
        const TARGET_STRIP_BYTES: u64 = 64 * 1024 * 1024;
        let strip_h = (TARGET_STRIP_BYTES / u64::from(row_bytes)).clamp(1, u64::from(h)) as u32;
        let mut strips: Vec<(u32, u32)> = Vec::new();
        let mut y0 = 0u32;
        while y0 < h {
            let sh = (h - y0).min(strip_h);
            strips.push((y0, sh));
            y0 += sh;
        }
        let slot_count = strips.len().min(2);
        let max_strip_bytes = u64::from(row_bytes) * u64::from(strip_h);
        let staging: Vec<wgpu::Buffer> = (0..slot_count)
            .map(|i| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(if i == 0 { "develop readback strip 0" } else { "develop readback strip 1" }),
                    size: max_strip_bytes,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();

        let submit_strip =
            |slot: usize, sy: u32, sh: u32| -> (usize, wgpu::SubmissionIndex, u64, std::sync::mpsc::Receiver<bool>) {
                let copy_bytes = u64::from(row_bytes) * u64::from(sh);
                let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("develop readback strip"),
                });
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: 0, y: sy, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &staging[slot],
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(row_bytes),
                            rows_per_image: Some(sh),
                        },
                    },
                    wgpu::Extent3d { width: w, height: sh, depth_or_array_layers: 1 },
                );
                let sub = self.queue.submit([enc.finish()]);
                let (tx, rx) = std::sync::mpsc::channel();
                staging[slot].slice(0..copy_bytes).map_async(wgpu::MapMode::Read, move |res| {
                    let _ = tx.send(res.is_ok());
                });
                (slot, sub, copy_bytes, rx)
            };

        let wait_mapped_ok = |sub: wgpu::SubmissionIndex, rx: &std::sync::mpsc::Receiver<bool>| -> bool {
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(sub),
                timeout: None,
            });
            match rx.try_recv() {
                Ok(ok) => ok,
                Err(_) => {
                    let _ = self.device.poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: None,
                    });
                    rx.try_recv().unwrap_or(false)
                }
            }
        };

        let cleanup_pending =
            |pending: Option<(usize, wgpu::SubmissionIndex, u64, std::sync::mpsc::Receiver<bool>)>| {
                if let Some((slot, sub, _, rx)) = pending
                    && wait_mapped_ok(sub, &rx)
                {
                    staging[slot].unmap();
                }
            };

        let mut pixels = vec![[0.0f32; 4]; w as usize * h as usize];
        let w_us = w as usize;

        let mut pending = Some(submit_strip(0, strips[0].0, strips[0].1));
        for i in 0..strips.len() {
            let (cur_y, cur_sh) = strips[i];
            let (cur_slot, cur_sub, cur_bytes, cur_rx) = pending.take().expect("strip submitted");

            // Submit the next strip BEFORE waiting for the current strip so GPU stays busy.
            if i + 1 < strips.len() {
                let next_slot = (i + 1) % slot_count;
                let (ny, nsh) = strips[i + 1];
                pending = Some(submit_strip(next_slot, ny, nsh));
            }

            if !wait_mapped_ok(cur_sub, &cur_rx) {
                cleanup_pending(pending);
                return None;
            }
            let slice = staging[cur_slot].slice(0..cur_bytes);
            let Ok(mapped) = slice.get_mapped_range() else {
                staging[cur_slot].unmap();
                cleanup_pending(pending);
                return None;
            };
            let dst_strip = &mut pixels[cur_y as usize * w_us..(cur_y + cur_sh) as usize * w_us];
            if bpp == 8 {
                let row_stride_u16 = (row_bytes / 2) as usize;
                let all: &[u16] = bytemuck::cast_slice(&mapped);
                dst_strip.par_chunks_mut(w_us).enumerate().for_each(|(ly, dst_row)| {
                    let row_start = ly * row_stride_u16;
                    let src_row = &all[row_start..row_start + w_us * 4];
                    for (dst_px, q) in dst_row.iter_mut().zip(src_row.as_chunks::<4>().0.iter()) {
                        *dst_px = [
                            half::f16::from_bits(q[0]).to_f32(),
                            half::f16::from_bits(q[1]).to_f32(),
                            half::f16::from_bits(q[2]).to_f32(),
                            half::f16::from_bits(q[3]).to_f32(),
                        ];
                    }
                });
            } else {
                let row_stride_px = (row_bytes / 16) as usize;
                let all: &[[f32; 4]] = bytemuck::cast_slice(&mapped);
                dst_strip.par_chunks_mut(w_us).enumerate().for_each(|(ly, dst_row)| {
                    let start = ly * row_stride_px;
                    dst_row.copy_from_slice(&all[start..start + w_us]);
                });
            }
            drop(mapped);
            staging[cur_slot].unmap();
        }
        Some(pixels)
    }

    fn encode_blit_f16_pipe(
        device: &wgpu::Device,
        pipe: &wgpu::ComputePipeline,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
    ) {
        let bg = bind(
            device,
            &pipe.get_bind_group_layout(0),
            &[
                (0, wgpu::BindingResource::TextureView(src_v)),
                (1, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop blit f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    fn encode_blit_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
    ) {
        Self::encode_blit_f16_pipe(&self.device, &self.pipes.blit_f16, enc, src_v, dst_v, w, h);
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
        extremes_src_v: Option<&wgpu::TextureView>,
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
            .write_buffer(&self.base_lut_buf, 0, bytemuck::cast_slice(&stage3.base_lut[..]));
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

        // Pure-GPU TonalityProtection extremes reduction (NO blocking CPU readback!):
        // evaluates full pre-protection Stage 3 (including B&W 6-hue mixer & ColorEditor/Balance)
        // on a <=192 px proxy of `extremes_src_v` (pre-AdaptiveTone/Structure), matching Swift.
        if stage3.uniforms.flags1[1] > 0.5 {
            let (pw, ph) = crate::spatial::proxy_dims(w, h, TONALITY_PROXY_MAX);
            let ex_src = extremes_src_v.unwrap_or(src_v);
            let proxy_in = self
                .pipes
                .spatial
                .run_downsample(&self.device, &self.queue, enc, ex_src, w, h, pw, ph);
            let proxy_in_v = view_of(&proxy_in);
            let proxy_toned = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("develop tonality stage3 proxy"),
                size: wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let proxy_toned_v = view_of(&proxy_toned);

            let mut pu_proxy = u;
            pu_proxy.dims[0] = pw as f32;
            pu_proxy.dims[1] = ph as f32;
            pu_proxy.flags1[1] = 0.0; // disable protection during extremes pass
            pu_proxy.flags1[2] = 0.0; // disable 3D LUTs (Swift extremes runs before LUT/toning)
            pu_proxy.flags1[3] = 0.0; // disable toning
            let proxy_u_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("develop tonality stage3 proxy u"),
                size: std::mem::size_of::<PointwiseUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.queue.write_buffer(&proxy_u_buf, 0, bytemuck::bytes_of(&pu_proxy));

            let proxy_bg = bind(
                &self.device,
                &self.pipes.stage3_f16.get_bind_group_layout(0),
                &[
                    (0, proxy_u_buf.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&proxy_in_v)),
                    (2, wgpu::BindingResource::TextureView(&proxy_toned_v)),
                    (3, self.tone_lut_buf.as_entire_binding()),
                    (4, self.color_lut_buf.as_entire_binding()),
                    (5, self.lut_data_buf.as_entire_binding()),
                    (6, self.base_lut_buf.as_entire_binding()),
                ],
            );
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop tonality stage3 proxy"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.stage3_f16);
                pass.set_bind_group(0, &proxy_bg, &[]);
                let (gx, gy) = groups(pw, ph);
                pass.dispatch_workgroups(gx, gy, 1);
            }

            let tru = TonalityReduceUniforms {
                dims: [pw, ph, pw, ph],
                cfg: [1.0, 0.0, 0.0, 0.0],
                knees: [u.protection[0], u.protection[1], 0.0, 0.0],
            };
            self.queue.write_buffer(&self.tonality_u_buf, 0, bytemuck::bytes_of(&tru));

            let luma_bg = bind(
                &self.device,
                &self.pipes.tonality_luma_proxy.get_bind_group_layout(0),
                &[
                    (0, self.tonality_u_buf.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&proxy_toned_v)),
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
                    (6, self.base_lut_buf.as_entire_binding()),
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

    fn hash_stage2b_pre_core(stage2a_key: &[u8; 32], flags: StageFlags, norm: &EditRecipe, dehaze_gain: f32) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s2b_pre_core");
        hsh.update(stage2a_key);
        hsh.update([u8::from(flags.has_dehaze)]);
        if flags.has_dehaze
            && let Some(dh) = norm.dehaze
        {
            hsh.update(dh.amount.to_bits().to_le_bytes());
            hsh.update(dehaze_gain.to_bits().to_le_bytes());
        }
        hsh.finalize().into()
    }

    fn hash_stage2c_core(stage2b_key: &[u8; 32], plan: &DevelopPlan, core_u: &DevelopUniforms) -> [u8; 32] {
        // Zero fields that Core does not read when handled by downstream stages (Stage 3, Finish,
        // or LayerCompositor) so editing layers/vignette/grain/Stage-3 never busts s2c_key or s3b_key!
        let mut u = *core_u;
        if u.grain_layers[3] == 0.0 {
            u.layers = bytemuck::Zeroable::zeroed();
        }
        if u.vignette[0] == 0.0 {
            u.vignette = [0.0; 4];
        }
        if u.grain_layers[0] == 0.0 {
            u.grain_layers[0] = 0.0;
            u.grain_layers[1] = 0.0;
            u.grain_layers[2] = 0.0;
        }
        if u.levels1[1] == 0.0 && u.levels1[2] == 0.0 {
            u.tone_lut = [[0.0; 4]; crate::params::CURVE_LUT_LEN];
        }
        if u.levels1[3] == 0.0 {
            u.bw0 = [0.0; 4];
            u.bw1 = [0.0; 4];
            u.bw_tint[0] = 0.0;
            u.bw_tint[1] = 0.0;
            u.bw_tint[2] = 0.0;
        }
        let mut hsh = Sha256::new();
        hsh.update(b"s2c_core");
        hsh.update(stage2b_key);
        hsh.update(bytemuck::bytes_of(&u));
        hsh.update(plan.guided_radius.to_bits().to_le_bytes());
        hsh.update(plan.guided_eps.to_bits().to_le_bytes());
        hsh.update([u8::from(plan.plain_blur), u8::from(plan.llap_active)]);
        hsh.update(plan.llap_sigma_r.to_bits().to_le_bytes());
        hsh.finalize().into()
    }

    fn hash_stage3b_pre_compositor(
        core_key: &[u8; 32],
        flags: StageFlags,
        norm: &EditRecipe,
        stage3: &Stage3Plan,
        orientation: u16,
    ) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s3b_pre_compositor");
        hsh.update(core_key);
        hsh.update([
            u8::from(flags.has_adaptive_tone),
            u8::from(flags.has_monochrome_structure),
            u8::from(stage3.stage3_active),
            u8::from(flags.has_smoothing),
        ]);
        hsh.update(orientation.to_le_bytes());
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
        if stage3.stage3_active {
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
            hsh.update(bytemuck::cast_slice(&stage3.base_lut[..]));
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
            u8::from(flags.has_adaptive_tone),
            u8::from(flags.has_monochrome_structure),
            u8::from(stage3.stage3_active),
            u8::from(flags.has_smoothing),
            u8::from(flags.has_compositor_layers),
            u8::from(flags.has_sharpening),
            u8::from(flags.has_purple_fringe),
            u8::from(flags.has_geometry),
        ]);
        hsh.update(orientation.to_le_bytes());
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
            hsh.update(bytemuck::cast_slice(&stage3.base_lut[..]));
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
        if flags.has_sharpening {
            let structure = crate::params::structure_amount(norm).unwrap_or(0.0);
            hsh.update(structure.to_bits().to_le_bytes());
            let (fine, range_sigma) = crate::params::clarity_fine_band(norm).unwrap_or((0.0, 0.0));
            hsh.update(fine.to_bits().to_le_bytes());
            hsh.update(range_sigma.to_bits().to_le_bytes());
            if let Some(sh) = norm.sharpening {
                for v in [sh.amount, sh.radius, sh.threshold, sh.halo_suppression] {
                    hsh.update(v.to_bits().to_le_bytes());
                }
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
                StageCacheSlot::Stage3bPreCompositor => loaded
                    .stage_caches
                    .stage3b_pre_compositor
                    .replace((key, dims, tex_f16))
                    .map(|(_, _, t)| t),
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
        let norm = crate::params::normalized_for_source(recipe, self.is_raw, self.monochrome_sensor);
        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw, self.monochrome_sensor);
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
        let has_stage2b_active = flags.has_dehaze;
        let has_any_pre_core = has_pre_lens_active || has_stage2a_active || has_stage2b_active;

        let core_u = plan.uniforms_for_extended_core(flags);
        let mut stage3 = Stage3Plan::from_recipe_with_source(
            recipe,
            self.lut_resolver.as_deref(),
            flags.stage3_handles_tone_lut(),
            flags.stage3_handles_bw(),
            flags.has_extended_finish,
            self.is_raw,
        );
        if let Some(curve) = &self.base_curve {
            stage3.base_lut = Arc::clone(curve);
        }

        let has_layers = flags.has_compositor_layers || self.mask_overlay.active_layer_index.is_some();
        let s1_key = self.hash_stage1_lens(src_w, src_h, has_pre_lens_active, lens_uniforms.as_ref());
        let s2a_key = Self::hash_stage2a_nr_moire(&s1_key, flags, &norm);
        let dehaze_gain = crate::params::dehaze_scene_gain(recipe, self.is_raw);
        let s2b_key = Self::hash_stage2b_pre_core(&s2a_key, flags, &norm, dehaze_gain);
        let s2c_key = Self::hash_stage2c_core(&s2b_key, &plan, &core_u);
        let s3b_key = Self::hash_stage3b_pre_compositor(&s2c_key, flags, &norm, &stage3, orientation);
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
        let mut remaining_orientation = orientation;

        // Pre-Compositor cache hit: skips Stage 1, 2a, 2b, Core, Stage 3, pre-layer EXIF orient,
        // and global smoothing completely on every layer slider drag tick (even on >50 MP frames)!
        let s3b_hit_dims = has_layers
            .then(|| {
                self.active
                    .as_ref()
                    .and_then(|a| a.stage_caches.stage3b_pre_compositor.as_ref())
                    .filter(|(k, _, _)| *k == s3b_key)
                    .map(|(_, dims, _)| *dims)
            })
            .flatten();

        if let Some((cw, ch)) = s3b_hit_dims {
            self.stage_cache_stats.stage3b_pre_compositor_hits += 1;
            if has_pre_lens_active {
                self.stage_cache_stats.stage1_lens_hits += 1;
            }
            if has_stage2a_active {
                self.stage_cache_stats.stage2a_nr_moire_hits += 1;
            }
            if has_any_pre_core {
                self.stage_cache_stats.stage2b_pre_core_hits += 1;
            }
            self.stage_cache_stats.stage2c_core_hits += 1;
            cur = WorkingTex::Cached(StageCacheSlot::Stage3bPreCompositor);
            cur_w = cw;
            cur_h = ch;
            remaining_orientation = 1;
        } else {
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
                        if let Some(next) = self.pipes.spatial.encode_noise_reduction_cached(
                            &self.device,
                            &self.queue,
                            &mut enc,
                            &sv,
                            cur_w,
                            cur_h,
                            nr,
                            Some(s1_key),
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

                // 2b. Pre-tone Spatial Pass: Dehaze.
                if flags.has_dehaze
                    && let Some(dh) = norm.dehaze.as_ref()
                {
                    let sv = self.working_view(&cur)?;
                    let next = self.pipes.spatial.run_dehaze_cached(
                        &self.device,
                        &self.queue,
                        &sv,
                        cur_w,
                        cur_h,
                        dh,
                        dehaze_gain,
                        Some(s2a_key),
                    );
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

            let has_downstream = flags.has_adaptive_tone
                || flags.has_monochrome_structure
                || stage3.stage3_active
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

        // 3b. Monochrome AdaptiveTone + Structure (display-referred local stages):
        // On RAW sources with `BaseToneCurve::Auto`, apply the filmic curve first so AdaptiveTone
        // and MonochromeStructure see display-referred luminance (matching Swift's `CIRAWFilter`
        // order). Both stages and `TonalityProtection` extremes share `pre_mono_origin`.
        let mut pre_mono_origin: Option<WorkingTex> = None;
        if flags.has_adaptive_tone || flags.has_monochrome_structure {
            if stage3.uniforms.dims[2] > 0.5 {
                let mut base_plan = Stage3Plan::base_curve_only(stage3.uniforms.dims[2]);
                base_plan.base_lut = Arc::clone(&stage3.base_lut);
                let next = self.tex_pool.acquire(
                    &self.device,
                    "ext base curve",
                    (cur_w, cur_h),
                    wgpu::TextureFormat::Rgba16Float,
                );
                let sv = self.working_view(&cur)?;
                let dv = view_of(&next);
                let mut enc = self.device.create_command_encoder(&Default::default());
                self.encode_stage3_f16(&mut enc, &sv, None, &dv, cur_w, cur_h, &base_plan);
                self.queue.submit([enc.finish()]);
                self.release_working(cur);
                cur = WorkingTex::Owned(next);
                stage3.uniforms.dims[2] = 0.0;
            }
            let origin_tex = cur;
            let origin_v = self.working_view(&origin_tex)?;
            let mut next_cur: Option<WorkingTex> = None;
            if flags.has_adaptive_tone
                && let Some(at) = norm.adaptive_tone.as_ref()
            {
                let mut enc = self.device.create_command_encoder(&Default::default());
                let ad = self.pipes.spatial.encode_adaptive_tone(
                    &self.device,
                    &self.queue,
                    &mut enc,
                    &origin_v,
                    Some(&origin_v),
                    cur_w,
                    cur_h,
                    at,
                );
                self.queue.submit([enc.finish()]);
                next_cur = Some(WorkingTex::Owned(ad));
            }
            if flags.has_monochrome_structure
                && let Some(mono) = norm.monochrome.as_ref()
            {
                let sv = match &next_cur {
                    Some(wt) => self.working_view(wt)?,
                    None => self.working_view(&origin_tex)?,
                };
                let mut enc = self.device.create_command_encoder(&Default::default());
                let st = self.pipes.spatial.encode_monochrome_structure(
                    &self.device,
                    &self.queue,
                    &mut enc,
                    &sv,
                    Some(&origin_v),
                    cur_w,
                    cur_h,
                    mono,
                );
                self.queue.submit([enc.finish()]);
                if let Some(prev) = next_cur.take() {
                    self.release_working(prev);
                }
                next_cur = Some(WorkingTex::Owned(st));
            }
            drop(origin_v);
            match next_cur {
                Some(nc) => {
                    pre_mono_origin = Some(origin_tex);
                    cur = nc;
                }
                None => {
                    cur = origin_tex;
                }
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
            let ev = pre_mono_origin.as_ref().and_then(|o| self.working_view(o));
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_stage3_f16(&mut enc, &sv, ev.as_ref(), &dv, cur_w, cur_h, &stage3);
            self.queue.submit([enc.finish()]);
            drop(ev);
            if let Some(orig) = pre_mono_origin.take() {
                self.release_working(orig);
            }
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        } else if let Some(orig) = pre_mono_origin.take() {
            self.release_working(orig);
        }

        // 4b. Global 3-Band Skin Smoothing + Unlimited-Layer Compositor (upright EXIF-oriented space).
        if remaining_orientation != 1 && has_layers {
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

        // Cache the pre-compositor Rgba16Float checkpoint even on >50 MP images when layers are active!
        if has_layers {
            match cur {
                WorkingTex::Owned(_) => {
                    cur = self.store_in_stage_cache(
                        StageCacheSlot::Stage3bPreCompositor,
                        s3b_key,
                        (cur_w, cur_h),
                        cur,
                    );
                }
                WorkingTex::Cached(StageCacheSlot::Stage3bPreCompositor) => {}
                WorkingTex::Source | WorkingTex::Cached(_) => {
                    if let Some(sv) = self.working_view(&cur) {
                        let dst = self.tex_pool.acquire(
                            &self.device,
                            "ext pre-compositor cache",
                            (cur_w, cur_h),
                            wgpu::TextureFormat::Rgba16Float,
                        );
                        let dv = view_of(&dst);
                        let mut enc = self.device.create_command_encoder(&Default::default());
                        self.encode_blit_f16(&mut enc, &sv, &dv, cur_w, cur_h);
                        self.queue.submit([enc.finish()]);
                        cur = self.store_in_stage_cache(
                            StageCacheSlot::Stage3bPreCompositor,
                            s3b_key,
                            (cur_w, cur_h),
                            WorkingTex::Owned(dst),
                        );
                    }
                }
            }
        }
        } // end `if s3b_hit_dims { ... } else { ... }`

        if has_layers {
            let mask_layers = norm.effective_mask_layers();
            if !mask_layers.is_empty() {
                let dst = {
                    let loaded_ref = self.active.as_ref()?;
                    let base_tex_ref: &wgpu::Texture = match &cur {
                        WorkingTex::Source => &loaded_ref.source,
                        WorkingTex::Cached(slot) => loaded_ref.stage_caches.get_tex(*slot)?,
                        WorkingTex::Owned(tex) => tex,
                    };
                    // Supply pre-Stage-3 color texture (before B&W / darkroom toning) whenever
                    // its dimensions match upright `(cur_w, cur_h)` so Control Point Color
                    // Selectivity and `ColorRange` sample original hues on B&W edits.
                    let orig_tex_ref: Option<&wgpu::Texture> = loaded_ref
                        .stage_caches
                        .get_tex(StageCacheSlot::Stage2cCore)
                        .or(Some(&loaded_ref.source))
                        .filter(|t| {
                            let sz = t.size();
                            sz.width == cur_w && sz.height == cur_h && !std::ptr::eq(*t, base_tex_ref)
                        });
                    let (layered_ref, stats) = self.compositor.composite_layers_from_gpu_texture(
                        &self.device,
                        &self.queue,
                        base_tex_ref,
                        orig_tex_ref,
                        cur_w,
                        cur_h,
                        self.source_tag,
                        s3b_key,
                        self.external_masks_tag,
                        &mask_layers,
                        self.external_masks.as_deref(),
                        self.active_layer_index,
                        self.mask_overlay,
                    );
                    self.last_compositor_stats = Some(stats);
                    let dst = self.tex_pool.acquire(
                        &self.device,
                        "ext layered f16",
                        (cur_w, cur_h),
                        wgpu::TextureFormat::Rgba16Float,
                    );
                    let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("ext layered f16"),
                    });
                    if layered_ref.format() == wgpu::TextureFormat::Rgba16Float {
                        enc.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: layered_ref,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyTextureInfo {
                                texture: &dst,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::Extent3d { width: cur_w, height: cur_h, depth_or_array_layers: 1 },
                        );
                    } else {
                        let sv = view_of(layered_ref);
                        let dv = view_of(&dst);
                        Self::encode_blit_f16_pipe(
                            &self.device,
                            &self.pipes.blit_f16,
                            &mut enc,
                            &sv,
                            &dv,
                            cur_w,
                            cur_h,
                        );
                    }
                    self.queue.submit([enc.finish()]);
                    dst
                };
                self.release_working(cur);
                cur = WorkingTex::Owned(dst);
            }
        }

        // 5. Post-pointwise Detail Passes (Sharpening, PurpleFringe).
        if flags.has_sharpening
            && let Some((amount, range_sigma)) = crate::params::clarity_fine_band(&norm)
        {
            let (sigma, fade) = crate::params::clarity_fine_sigma(cur_w, cur_h);
            let sv = self.working_view(&cur)?;
            let mut enc = self.device.create_command_encoder(&Default::default());
            let next = self.pipes.spatial.encode_structure(
                &self.device,
                &self.queue,
                &mut enc,
                &sv,
                cur_w,
                cur_h,
                amount * fade,
                sigma,
                range_sigma,
            );
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }
        if flags.has_sharpening
            && let Some(amount) = crate::params::structure_amount(&norm)
        {
            let sv = self.working_view(&cur)?;
            let mut enc = self.device.create_command_encoder(&Default::default());
            let next = self.pipes.spatial.encode_structure(
                &self.device,
                &self.queue,
                &mut enc,
                &sv,
                cur_w,
                cur_h,
                amount,
                crate::params::STRUCTURE_SIGMA_PX,
                0.0,
            );
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }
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
            "{}:{}:{:?}:{:?}:{:?}:{:?}",
            recipe.content_hash(),
            u8::from(self.is_raw) | (u8::from(self.monochrome_sensor) << 1),
            wb_key,
            self.mask_overlay.active_layer_index,
            self.mask_overlay.color.map(f32::to_bits),
            self.mask_overlay.display,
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
            // Keep any existing mipmapped output texture to reuse in-place when dimensions match
            // (zero allocation during slider drags!).
            let prev = self.active.as_mut().and_then(|a| a.extended_cache.take());
            if let Some((tex, ow, oh)) = self.run_extended_gpu(recipe) {
                let mip_levels = mip_level_count(ow, oh);
                let (mip_tex, view_binds) = match prev {
                    Some(p) if p.out_size == (ow, oh) && p.mip_levels == mip_levels => (p.texture, p.view_binds),
                    _ => (
                        self.device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("develop extended mipped"),
                            size: wgpu::Extent3d { width: ow, height: oh, depth_or_array_layers: 1 },
                            mip_level_count: mip_levels,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba16Float,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::STORAGE_BINDING
                                | wgpu::TextureUsages::COPY_DST
                                | wgpu::TextureUsages::COPY_SRC,
                            view_formats: &[],
                        }),
                        Vec::new(),
                    ),
                };
                let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("develop extended mips"),
                });
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &mip_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d { width: ow, height: oh, depth_or_array_layers: 1 },
                );
                self.encode_texture_mips(&mut enc, &mip_tex, ow, oh, mip_levels);
                self.queue.submit([enc.finish()]);
                self.tex_pool.release(tex);

                if let Some(loaded) = self.active.as_mut() {
                    loaded.extended_cache = Some(ExtendedCache {
                        recipe_hash,
                        out_size: (ow, oh),
                        mip_levels,
                        texture: mip_tex,
                        view_binds,
                    });
                }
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
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw, self.monochrome_sensor);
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
                let max_lod = ext.mip_levels.saturating_sub(1) as f32;
                let lod = scale.log2().clamp(0.0, max_lod);
                let u = DevelopUniforms {
                    sizes: [dw, dh, 1.0, 1.0],
                    view: [origin[0], origin[1], scale, lod],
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

    fn encode_histogram_into(&mut self, recipe: &EditRecipe, async_slot: Option<usize>) -> bool {
        if self.active.is_none() {
            return false;
        }
        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw, self.monochrome_sensor);

        if flags.uses_extended_pipeline() || self.mask_overlay.active_layer_index.is_some() {
            self.ensure_extended_cache(recipe);
            let Some(loaded) = self.active.as_ref() else {
                return false;
            };
            let Some(ext) = loaded.extended_cache.as_ref() else {
                return false;
            };
            let (ew, eh) = ext.out_size;
            let hist_level = choose_proxy_level(ew, eh);
            let stride = 1u32 << hist_level;
            let (sw, sh) = (ew.div_ceil(stride).max(1), eh.div_ceil(stride).max(1));
            let cfg: [u32; 4] = [stride, sw, sh, 0];
            self.queue.write_buffer(&self.hist_linear_u_buf, 0, bytemuck::bytes_of(&cfg));

            let ext_v = ext.texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: 0,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bg = bind(
                &self.device,
                &self.pipes.histogram_linear.get_bind_group_layout(0),
                &[
                    (1, wgpu::BindingResource::TextureView(&ext_v)),
                    (4, self.hist_buf.as_entire_binding()),
                    (5, self.hist_linear_u_buf.as_entire_binding()),
                ],
            );
            let dst_read = match async_slot {
                Some(idx) => &self.hist_async_slots[idx].buffer,
                None => &self.hist_read,
            };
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
            enc.copy_buffer_to_buffer(&self.hist_buf, 0, dst_read, 0, 1024 * 4);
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
            let dst_read = match async_slot {
                Some(idx) => &self.hist_async_slots[idx].buffer,
                None => &self.hist_read,
            };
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
            enc.copy_buffer_to_buffer(&self.hist_buf, 0, dst_read, 0, 1024 * 4);
            self.queue.submit([enc.finish()]);
        }
        true
    }

    /// Computes a 256-bin R/G/B/Luma histogram on the GPU over the proxy level
    /// (or over the post-Stage-1..7 `extended_cache` texture when Stage 1–6 tools are active;
    /// workgroup-privatised atomics; reads back only 4 KiB).
    pub fn compute_histogram(&mut self, recipe: &EditRecipe) -> Option<Histogram> {
        if !self.encode_histogram_into(recipe, None) {
            return None;
        }
        let slice = self.hist_read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res.is_ok());
        });
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        if !rx.try_recv().unwrap_or(false) {
            return None;
        }
        let Ok(data) = slice.get_mapped_range() else {
            self.hist_read.unmap();
            return None;
        };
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

    /// Starts a non-blocking double-buffered GPU histogram readback tagged with `tag`.
    /// Returns `true` if a free readback slot was available and the GPU pass was submitted;
    /// returns `false` without blocking if both slots are currently in flight or no image is loaded.
    pub fn begin_histogram_readback(&mut self, recipe: &EditRecipe, tag: u64) -> bool {
        let first = self.hist_async_next;
        let second = (first + 1) % self.hist_async_slots.len();
        let slot_idx = if !self.hist_async_slots[first].mapping {
            first
        } else if !self.hist_async_slots[second].mapping {
            second
        } else {
            return false;
        };

        if !self.encode_histogram_into(recipe, Some(slot_idx)) {
            return false;
        }

        let slot = &mut self.hist_async_slots[slot_idx];
        slot.tag = tag;
        slot.ready.store(false, Ordering::Release);
        slot.ok.store(false, Ordering::Release);
        let ready = Arc::clone(&slot.ready);
        let ok = Arc::clone(&slot.ok);
        slot.buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
            ok.store(res.is_ok(), Ordering::Release);
            ready.store(true, Ordering::Release);
        });
        slot.mapping = true;
        self.hist_async_next = (slot_idx + 1) % self.hist_async_slots.len();
        true
    }

    /// Polls the device non-blockingly (`PollType::Poll`) and harvests any completed
    /// async histogram readback, returning the newest completed `(tag, Histogram)`.
    pub fn poll_histogram_readback(&mut self) -> Option<(u64, Histogram)> {
        let _ = self.device.poll(wgpu::PollType::Poll);
        let mut newest: Option<(u64, Histogram)> = None;
        for slot in &mut self.hist_async_slots {
            if slot.mapping && slot.ready.load(Ordering::Acquire) {
                if slot.ok.load(Ordering::Acquire) {
                    if let Ok(data) = slot.buffer.slice(..).get_mapped_range() {
                        let raw: &[u32] = bytemuck::cast_slice(&data);
                        let mut h = Histogram::default();
                        h.r.copy_from_slice(&raw[0..256]);
                        h.g.copy_from_slice(&raw[256..512]);
                        h.b.copy_from_slice(&raw[512..768]);
                        h.luma.copy_from_slice(&raw[768..1024]);
                        drop(data);
                        if newest.as_ref().is_none_or(|(t, _)| slot.tag >= *t) {
                            newest = Some((slot.tag, h));
                        }
                    }
                    slot.buffer.unmap();
                }
                slot.mapping = false;
                slot.ready.store(false, Ordering::Release);
            }
        }
        newest
    }

    /// Returns `true` if at least one double-buffered async histogram readback is in flight.
    pub fn has_pending_histogram_readback(&self) -> bool {
        self.hist_async_slots.iter().any(|s| s.mapping)
    }

    /// Full-resolution tiled GPU export into a copy-on-write 256² [`TileImage`].
    /// Always uses [`MomentsQuality::Full`] and respects EXIF orientation (`1..=8`)
    /// plus all Stage 1–3 tools.
    pub fn export_tiled(&mut self, recipe: &EditRecipe) -> Option<(TileImage, ExportStats)> {
        let (width, height) = self.image_size()?;
        let started = Instant::now();

        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw, self.monochrome_sensor);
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

        let loaded = self.active.as_ref().expect("active checked");
        let orientation = loaded.orientation;
        let (out_w, out_h) = GeometryMath::exif_oriented_size(width, height, orientation);
        let ab_v = view_of(&loaded.guided.textures[2]);
        let llap_v = view_of(&loaded.llap.collapse_pyr[0]);

        // Double-buffered large-chunk readback (up to 2048² = 64 × 256² tiles per chunk),
        // replacing ~950 sequential 256² `device.poll(Wait)` stalls on 60 MP exports with
        // ~20 overlapped GPU/CPU chunks.
        const EXPORT_CHUNK_DIM: u32 = 2048; // exact multiple of TILE_SIZE (256)
        let max_chunk_w = out_w.min(EXPORT_CHUNK_DIM);
        let max_chunk_h = out_h.min(EXPORT_CHUNK_DIM);
        let row_bytes = (max_chunk_w * 16).div_ceil(256) * 256;

        #[derive(Clone, Copy)]
        struct ExportChunk {
            x0: u32,
            y0: u32,
            w: u32,
            h: u32,
        }
        let mut chunks = Vec::new();
        let mut cy = 0u32;
        while cy < out_h {
            let ch = (out_h - cy).min(EXPORT_CHUNK_DIM);
            let mut cx = 0u32;
            while cx < out_w {
                let cw = (out_w - cx).min(EXPORT_CHUNK_DIM);
                chunks.push(ExportChunk { x0: cx, y0: cy, w: cw, h: ch });
                cx += cw;
            }
            cy += ch;
        }

        struct ChunkSlot {
            tile_tex: wgpu::Texture,
            uniform_buf: wgpu::Buffer,
            readback: wgpu::Buffer,
            bg: wgpu::BindGroup,
        }

        let slot_count = chunks.len().min(2);
        let slots: Vec<ChunkSlot> = (0..slot_count)
            .map(|i| {
                let tile_tex = storage_tex(
                    &self.device,
                    if i == 0 { "develop export chunk 0" } else { "develop export chunk 1" },
                    (max_chunk_w, max_chunk_h),
                    wgpu::TextureFormat::Rgba32Float,
                    wgpu::TextureUsages::COPY_SRC,
                );
                let uniform_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("develop export chunk uniforms"),
                    size: std::mem::size_of::<DevelopUniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("develop chunk readback"),
                    size: u64::from(row_bytes) * u64::from(max_chunk_h),
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let tile_v = view_of(&tile_tex);
                let bg = bind(
                    &self.device,
                    &self.pipes.export.get_bind_group_layout(0),
                    &[
                        (0, uniform_buf.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                        (2, wgpu::BindingResource::TextureView(&ab_v)),
                        (3, wgpu::BindingResource::TextureView(&llap_v)),
                        (4, wgpu::BindingResource::TextureView(&tile_v)),
                    ],
                );
                ChunkSlot { tile_tex, uniform_buf, readback, bg }
            })
            .collect();

        let submit_chunk = |slot_idx: usize,
                            chunk: ExportChunk|
         -> (usize, wgpu::SubmissionIndex, u64, std::sync::mpsc::Receiver<bool>) {
            let slot = &slots[slot_idx];
            let mut u = plan.uniforms;
            u.sizes = [
                width as f32,
                height as f32,
                loaded.guided.proxy_size.0 as f32,
                loaded.guided.proxy_size.1 as f32,
            ];
            u.view = [chunk.x0 as f32, chunk.y0 as f32, 1.0, 0.0];
            u.dest = [max_chunk_w as f32, max_chunk_h as f32, 1.0, f32::from(orientation)];
            self.queue.write_buffer(&slot.uniform_buf, 0, bytemuck::bytes_of(&u));

            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop export chunk"),
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop export chunk"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.export);
                pass.set_bind_group(0, &slot.bg, &[]);
                let (gx, gy) = groups(chunk.w, chunk.h);
                pass.dispatch_workgroups(gx, gy, 1);
            }
            let copy_bytes = u64::from(row_bytes) * u64::from(chunk.h);
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &slot.tile_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &slot.readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row_bytes),
                        rows_per_image: Some(chunk.h),
                    },
                },
                wgpu::Extent3d { width: chunk.w, height: chunk.h, depth_or_array_layers: 1 },
            );
            let sub = self.queue.submit([enc.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            slot.readback.slice(0..copy_bytes).map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res.is_ok());
            });
            (slot_idx, sub, copy_bytes, rx)
        };

        let wait_mapped_ok = |sub: wgpu::SubmissionIndex, rx: &std::sync::mpsc::Receiver<bool>| -> bool {
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(sub),
                timeout: None,
            });
            match rx.try_recv() {
                Ok(ok) => ok,
                Err(_) => {
                    let _ = self.device.poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: None,
                    });
                    rx.try_recv().unwrap_or(false)
                }
            }
        };

        let cleanup_pending =
            |pending: Option<(usize, wgpu::SubmissionIndex, u64, std::sync::mpsc::Receiver<bool>)>| {
                if let Some((slot_idx, sub, _, rx)) = pending
                    && wait_mapped_ok(sub, &rx)
                {
                    slots[slot_idx].readback.unmap();
                }
            };

        let mut out = TileImage::new(out_w, out_h);
        let row_stride_px = (row_bytes / 16) as usize;
        let mut tiles_done = 0u32;

        if !chunks.is_empty() {
            let mut pending = Some(submit_chunk(0, chunks[0]));
            for i in 0..chunks.len() {
                let chunk = chunks[i];
                let (cur_slot, cur_sub, cur_bytes, cur_rx) = pending.take().expect("chunk submitted");

                // Queue next chunk onto the alternate staging slot before blocking on the current chunk.
                if i + 1 < chunks.len() {
                    let next_slot = (i + 1) % slot_count;
                    pending = Some(submit_chunk(next_slot, chunks[i + 1]));
                }

                if !wait_mapped_ok(cur_sub, &cur_rx) {
                    cleanup_pending(pending);
                    return None;
                }
                let slice = slots[cur_slot].readback.slice(0..cur_bytes);
                let Ok(mapped) = slice.get_mapped_range() else {
                    slots[cur_slot].readback.unmap();
                    cleanup_pending(pending);
                    return None;
                };
                let floats: &[[f32; 4]] = bytemuck::cast_slice(&mapped);

                let tx0 = chunk.x0 / TILE_SIZE;
                let tx1 = (chunk.x0 + chunk.w).div_ceil(TILE_SIZE);
                let ty0 = chunk.y0 / TILE_SIZE;
                let ty1 = (chunk.y0 + chunk.h).div_ceil(TILE_SIZE);
                let chunk_tiles_x = (tx1 - tx0) as usize;
                let chunk_tiles_y = (ty1 - ty0) as usize;
                let chunk_tile_count = chunk_tiles_x * chunk_tiles_y;

                let unpacked: Vec<(u32, u32, Arc<RgbaTile>)> = (0..chunk_tile_count)
                    .into_par_iter()
                    .map(|idx| {
                        let ty = ty0 + (idx / chunk_tiles_x) as u32;
                        let tx = tx0 + (idx % chunk_tiles_x) as u32;
                        let r = out.tile_rect(tx, ty);
                        let local_x0 = (r.x - chunk.x0) as usize;
                        let local_y0 = (r.y - chunk.y0) as usize;
                        let mut pixels = Vec::with_capacity(r.width as usize * r.height as usize);
                        for ly in 0..r.height as usize {
                            let start = (local_y0 + ly) * row_stride_px + local_x0;
                            pixels.extend_from_slice(&floats[start..start + r.width as usize]);
                        }
                        (tx, ty, Arc::new(RgbaTile { width: r.width, height: r.height, pixels }))
                    })
                    .collect();

                drop(mapped);
                slots[cur_slot].readback.unmap();

                for (tx, ty, tile) in unpacked {
                    out.replace_tile(tx, ty, tile);
                    tiles_done += 1;
                }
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
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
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

    /// Renders the currently loaded image with `recipe` into the reusable offscreen
    /// `Rgba16Float` target (`COPY_SRC`) and returns a reference to it for GPU readback
    /// (used by full-recipe hardware video export). Does NOT perform a redundant sync
    /// `device.poll(Wait)` because the caller's subsequent `copy_texture_to_buffer`
    /// executes in strict queue order.
    pub fn render_graded_frame_rgba16f(
        &mut self,
        width: u32,
        height: u32,
        recipe: &EditRecipe,
        quality: MomentsQuality,
    ) -> Option<&wgpu::Texture> {
        let format = wgpu::TextureFormat::Rgba16Float;
        let target_size = (width.max(1), height.max(1));
        let _ = self.prepare_view(format, target_size, DevelopView::Fit, recipe, quality);
        if self.offscreen_target.as_ref().is_none_or(|(sz, _)| *sz != target_size) {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("develop offscreen"),
                size: wgpu::Extent3d { width: target_size.0, height: target_size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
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
        self.offscreen_target.as_ref().map(|(_, tex)| tex)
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
    if value.is_finite() {
        half::f16::from_f32(value.clamp(-65504.0, 65504.0)).to_bits()
    } else {
        half::f16::from_f32(value).to_bits()
    }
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
        validate_wgsl("spatial_r32f", &crate::spatial::spatial_wgsl_with_storage("r32float"));
        validate_wgsl("spatial_f16", &crate::spatial::spatial_wgsl_with_storage("rgba16float"));
        validate_wgsl("pointwise", crate::pointwise::POINTWISE_WGSL);
        validate_wgsl("brush", include_str!("shaders/brush.wgsl"));
        validate_wgsl("masks", crate::masks::MASKS_WGSL);
        validate_wgsl("retouch", include_str!("shaders/retouch.wgsl"));
        validate_wgsl("compositor", crate::compositor::COMPOSITOR_WGSL);
        validate_wgsl("compositor_blit_rgba16f", crate::compositor::BLIT_RGBA16F_WGSL);
        validate_wgsl("compositor_mask_to_r16f", crate::compositor::BLIT_MASK_TO_R16F_WGSL);
        validate_wgsl("compositor_atlas_to_r32f", crate::compositor::BLIT_ATLAS_SLICE_TO_R32F_WGSL);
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

    #[test]
    fn linear_gradient_layer_drag_hits_pre_compositor_mask_and_blur_caches_with_cpu_parity() {
        let gpu = match mirume_gpu::GpuContext::new_headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU adapter, skipping linear gradient drag cache test: {e}");
                return;
            }
        };
        let (w, h) = (96u32, 72u32);
        let src = crate::cpu::generate_synthetic_target(w, h);
        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba_f32(w, h, &src, 1);

        let linear_mask = crate::recipe::SwiftMask {
            components: vec![crate::recipe::MaskComponent::new(crate::recipe::MaskShape::Linear(
                crate::recipe::LinearGradient {
                    start: crate::recipe::NormalizedPoint::new(0.5, 0.1),
                    end: crate::recipe::NormalizedPoint::new(0.5, 0.75),
                    tone: 0.0,
                    color: 0.0,
                },
            ))],
            feather: 0.0,
        };
        let mut disabled_layer = crate::recipe::MaskLayer::new(
            "Disabled",
            linear_mask.clone(),
            EditRecipe {
                exposure: Some(crate::recipe::Exposure {
                    exposure: 0.5,
                    contrast: 0.0,
                    brightness: 0.0,
                    saturation: 0.0,
                }),
                ..Default::default()
            },
        );
        disabled_layer.is_enabled = false;

        let active_layer = crate::recipe::MaskLayer::new(
            "Sky Gradient",
            linear_mask,
            EditRecipe {
                exposure: Some(crate::recipe::Exposure {
                    exposure: -0.4,
                    contrast: 10.0,
                    brightness: 0.0,
                    saturation: 5.0,
                }),
                high_dynamic_range: Some(crate::recipe::HighDynamicRange {
                    highlights: -15.0,
                    shadows: 20.0,
                    whites: 0.0,
                    blacks: 0.0,
                }),
                ..Default::default()
            },
        );

        let mut recipe = EditRecipe {
            exposure: Some(crate::recipe::Exposure {
                exposure: 0.15,
                contrast: 8.0,
                brightness: 0.0,
                saturation: 0.0,
            }),
            color_balance: Some(crate::recipe::ColorBalance {
                midtones: crate::recipe::ColorBalanceZone::new(40.0, 12.0, 0.0, 0.0),
                ..Default::default()
            }),
            mask_layers: Some(vec![disabled_layer, active_layer]),
            ..Default::default()
        };

        // Raw index 1 maps to effective index 0 (because raw index 0 is disabled!).
        engine.set_active_layer_index(Some(1));
        let fmt = wgpu::TextureFormat::Rgba16Float;

        // Frame 1: cold pass populates Stage3bPreCompositor, MaskAtlas slot 0, and SpatialBlurCache.
        engine.prepare_view(fmt, (192, 144), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        let st1 = engine.last_compositor_stats().expect("compositor ran").clone();
        assert_eq!(st1.layers_total, 1);
        assert_eq!(st1.layers_executed, 1);
        assert_eq!(st1.mask_evaluations, 1);
        assert_eq!(st1.mask_cache_hits, 0);

        let pool_warm = engine.texture_pool_stats();
        let cache_warm = engine.stage_cache_stats();

        // Drag Exposure and Shadows on the Linear Gradient layer across 4 ticks:
        // MUST hit Stage3bPreCompositor, MaskAtlas cache, and SpatialBlurCache with 0 new pool allocations!
        for step in 1..=4 {
            let ml = &mut recipe.mask_layers.as_mut().unwrap()[1];
            ml.adjustments.exposure.as_mut().unwrap().exposure = -0.4 - 0.2 * step as f64;
            ml.adjustments.high_dynamic_range.as_mut().unwrap().shadows = 20.0 + 10.0 * step as f64;
            engine.prepare_view(fmt, (192, 144), DevelopView::Fit, &recipe, MomentsQuality::Drag);

            let cs = engine.last_compositor_stats().expect("compositor ran");
            assert_eq!(cs.mask_evaluations, 0, "drag tick {step} must NOT re-evaluate mask");
            assert_eq!(cs.mask_cache_hits, 1, "drag tick {step} must hit mask cache");
            assert_eq!(cs.spatial_blur_cache_hits, 1, "drag tick {step} must hit spatial blur cache");
        }

        let cache_after = engine.stage_cache_stats();
        let pool_after = engine.texture_pool_stats();
        assert_eq!(
            cache_after.stage3b_pre_compositor_hits,
            cache_warm.stage3b_pre_compositor_hits + 4,
            "every layer drag tick must hit Stage3bPreCompositor: {cache_warm:?} -> {cache_after:?}"
        );
        assert_eq!(
            pool_after.allocations, pool_warm.allocations,
            "steady-state Linear Gradient drags must allocate 0 new pooled textures: {pool_warm:?} -> {pool_after:?}"
        );

        // Verify GPU vs CPU parity (<= 1/255 in display sRGB) on the dragged state!
        let (gpu_tex, gw, gh) = engine.run_extended_gpu(&recipe).expect("extended gpu");
        assert_eq!((gw, gh), (w, h));
        let gpu_px = engine.readback_texture_rgba_f32(&gpu_tex, gw, gh).expect("readback");
        let (cpu_px, cw, ch) = crate::cpu::render_cpu_with_context(
            &src,
            w,
            h,
            &recipe,
            MomentsQuality::Full,
            crate::cpu::DevelopContext::default(),
        );
        assert_eq!((cw, ch), (w, h));
        let mut max_diff = 0.0f32;
        for (g, c) in gpu_px.iter().zip(&cpu_px) {
            let gd = crate::masks::encode_display_rgb([g[0].max(0.0), g[1].max(0.0), g[2].max(0.0)]);
            let cd = crate::masks::encode_display_rgb([c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]);
            for ch in 0..3 {
                max_diff = max_diff.max((gd[ch] - cd[ch]).abs());
            }
        }
        assert!(
            max_diff <= 1.0 / 255.0,
            "Linear Gradient Exposure/Shadows GPU vs CPU parity diff {max_diff} > 1/255"
        );

        // Toggle Red Mask Overlay (M) on raw index 1 (effective index 0): must hit Stage3bPreCompositor
        // and mask cache, and match CPU parity!
        let ov = MaskOverlayConfig { active_layer_index: Some(1), ..Default::default() };
        engine.set_mask_overlay(ov);
        let before_ov = engine.stage_cache_stats();
        let (gpu_ov_tex, _, _) = engine.run_extended_gpu(&recipe).expect("extended gpu overlay");
        let after_ov = engine.stage_cache_stats();
        assert_eq!(
            after_ov.stage3b_pre_compositor_hits,
            before_ov.stage3b_pre_compositor_hits + 1,
            "toggling Red Mask Overlay must hit Stage3bPreCompositor"
        );
        let gpu_ov_px = engine.readback_texture_rgba_f32(&gpu_ov_tex, w, h).expect("readback ov");
        let cpu_ctx = crate::cpu::DevelopContext { mask_overlay: ov, ..Default::default() };
        let (cpu_ov_px, _, _) = crate::cpu::render_cpu_with_context(&src, w, h, &recipe, MomentsQuality::Full, cpu_ctx);
        let mut ov_diff = 0.0f32;
        for (g, c) in gpu_ov_px.iter().zip(&cpu_ov_px) {
            let gd = crate::masks::encode_display_rgb([g[0].max(0.0), g[1].max(0.0), g[2].max(0.0)]);
            let cd = crate::masks::encode_display_rgb([c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]);
            for ch in 0..3 {
                ov_diff = ov_diff.max((gd[ch] - cd[ch]).abs());
            }
        }
        assert!(ov_diff <= 1.0 / 255.0, "Mapped overlay GPU vs CPU parity diff {ov_diff} > 1/255");

        // Editing global Exposure must invalidate Stage3bPreCompositor & spatial blur cache cleanly
        // (and still match CPU parity <= 1/255)!
        engine.set_mask_overlay(MaskOverlayConfig::default());
        recipe.exposure.as_mut().unwrap().exposure = 0.85;
        let (gpu_g_tex, _, _) = engine.run_extended_gpu(&recipe).expect("extended gpu global edit");
        let gpu_g_px = engine.readback_texture_rgba_f32(&gpu_g_tex, w, h).expect("readback global");
        let (cpu_g_px, _, _) = crate::cpu::render_cpu_with_context(
            &src,
            w,
            h,
            &recipe,
            MomentsQuality::Full,
            crate::cpu::DevelopContext::default(),
        );
        let mut g_diff = 0.0f32;
        for (g, c) in gpu_g_px.iter().zip(&cpu_g_px) {
            let gd = crate::masks::encode_display_rgb([g[0].max(0.0), g[1].max(0.0), g[2].max(0.0)]);
            let cd = crate::masks::encode_display_rgb([c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]);
            for ch in 0..3 {
                g_diff = g_diff.max((gd[ch] - cd[ch]).abs());
            }
        }
        assert!(g_diff <= 1.0 / 255.0, "Global edit after layer drag GPU vs CPU parity diff {g_diff} > 1/255");
    }

    #[test]
    fn nr_model_cache_hits_and_host_readability_on_slider_drags() {
        let gpu = match mirume_gpu::GpuContext::new_headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU adapter, skipping NR cache test: {e}");
                return;
            }
        };
        let (w, h) = (512u32, 384u32);
        let mut state = 0x517C_C1B7_2722_0A95u64;
        let mut uniform = || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((state >> 40) as f32 + 0.5) / (1u64 << 24) as f32
        };
        let mut src = Vec::with_capacity((w * h) as usize);
        for _y in 0..h {
            for x in 0..w {
                let level = 0.02 * 2f32.powi((x * 6 / w) as i32);
                let mut ch = |v: f32| {
                    let g = (uniform() + uniform() + uniform() + uniform() - 2.0) * 3f32.sqrt();
                    (v + (4e-4 * v).sqrt() * g).max(0.0)
                };
                src.push([ch(level), ch(level * 0.9), ch(level * 0.8), 1.0]);
            }
        }
        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba_f32(w, h, &src, 1);

        let fmt = wgpu::TextureFormat::Rgba16Float;
        let mut recipe = EditRecipe {
            noise_reduction: Some(crate::recipe::NoiseReduction {
                luminance: Some(30.0),
                color: Some(50.0),
                detail: Some(50.0),
            }),
            ..Default::default()
        };

        // Frame 1: cold miss populates host-readable (NoiseModel, ChromaNoiseModel).
        engine.prepare_view(fmt, (256, 192), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        let st1 = engine.spatial_cache_stats();
        assert_eq!(st1.nr_luma_model_misses, 1);
        assert_eq!(st1.nr_chroma_model_misses, 1);
        assert_eq!(st1.nr_luma_model_hits, 0);
        assert_eq!(st1.nr_chroma_model_hits, 0);
        let (luma_m, chroma_m) = engine.cached_nr_models();
        assert!(luma_m.is_some() && chroma_m.is_some(), "both NR models must be host-readable");

        // Dragging Color NR alone hits BOTH cached NoiseModel and cached ChromaNoiseModel (0 re-measures).
        for c in [75.0, 25.0] {
            recipe.noise_reduction = Some(crate::recipe::NoiseReduction {
                luminance: Some(30.0),
                color: Some(c),
                detail: Some(50.0),
            });
            engine.prepare_view(fmt, (256, 192), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        }
        let st_color = engine.spatial_cache_stats();
        assert_eq!(st_color.nr_luma_model_misses, 1, "dragging Color NR must never re-measure luma model");
        assert_eq!(st_color.nr_chroma_model_misses, 1, "dragging Color NR must never re-measure chroma model");
        assert_eq!(st_color.nr_luma_model_hits, 2);
        assert_eq!(st_color.nr_chroma_model_hits, 2);
        assert_eq!(engine.cached_nr_models(), (luma_m, chroma_m));

        // Dragging Luminance NR or NR Detail hits the cached NoiseModel (luma), while re-measuring
        // ChromaNoiseModel on the new luma-denoised result so preview matches full-res export identically!
        for (l, c, d) in [(55.0, 25.0, 50.0), (55.0, 25.0, 20.0)] {
            recipe.noise_reduction = Some(crate::recipe::NoiseReduction {
                luminance: Some(l),
                color: Some(c),
                detail: Some(d),
            });
            engine.prepare_view(fmt, (256, 192), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        }
        let st_drag = engine.spatial_cache_stats();
        assert_eq!(st_drag.nr_luma_model_misses, 1, "dragging Luminance NR / Detail must hit cached luma model");
        assert_eq!(st_drag.nr_luma_model_hits, 4);
        assert_eq!(
            st_drag.nr_chroma_model_misses, 3,
            "dragging Luminance NR / Detail must re-measure ChromaNoiseModel"
        );
        assert_eq!(st_drag.nr_chroma_model_hits, 2);

        // Verify the cached preview matches a completely fresh full-res export bit-for-bit.
        let (preview_tiles, _) = engine.export_tiled(&recipe).expect("cached export");
        let mut fresh_engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        fresh_engine.load_rgba_f32(w, h, &src, 1);
        let (fresh_tiles, _) = fresh_engine.export_tiled(&recipe).expect("fresh export");
        assert_eq!(
            engine.cached_nr_models(),
            fresh_engine.cached_nr_models(),
            "re-measured ChromaNoiseModel must match fresh export identically"
        );
        assert_eq!(
            preview_tiles.to_rgba_f32(),
            fresh_tiles.to_rgba_f32(),
            "preview after Lum/Detail drag must match fresh full-res export identically"
        );

        // Upstream Stage 1 Lens edit changes s1_key -> cleanly invalidates and re-measures!
        let st_before_lens = engine.spatial_cache_stats();
        recipe.lens = Some(crate::recipe::LensCorrection {
            distortion: 6.0,
            ..Default::default()
        });
        engine.prepare_view(fmt, (256, 192), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        let st_lens = engine.spatial_cache_stats();
        assert_eq!(
            st_lens.nr_luma_model_misses,
            st_before_lens.nr_luma_model_misses + 1,
            "upstream Lens edit must invalidate luma NR model"
        );
        assert_eq!(
            st_lens.nr_chroma_model_misses,
            st_before_lens.nr_chroma_model_misses + 1,
            "upstream Lens edit must invalidate chroma NR model"
        );
    }

    #[test]
    fn dehaze_airlight_cache_hits_on_slider_drags_with_cpu_parity() {
        let gpu = match mirume_gpu::GpuContext::new_headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU adapter, skipping Dehaze cache test: {e}");
                return;
            }
        };
        let (w, h) = (160u32, 128u32);
        let src: Vec<[f32; 4]> = crate::cpu::generate_synthetic_target(w, h)
            .into_iter()
            .map(|p| {
                [
                    half::f16::from_bits(f32_to_f16(p[0])).to_f32(),
                    half::f16::from_bits(f32_to_f16(p[1])).to_f32(),
                    half::f16::from_bits(f32_to_f16(p[2])).to_f32(),
                    half::f16::from_bits(f32_to_f16(p[3])).to_f32(),
                ]
            })
            .collect();
        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba_f32(w, h, &src, 1);

        let fmt = wgpu::TextureFormat::Rgba16Float;
        let mut recipe = EditRecipe {
            dehaze: Some(crate::recipe::Dehaze { amount: 30.0 }),
            ..Default::default()
        };
        engine.prepare_view(fmt, (160, 128), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        let st1 = engine.spatial_cache_stats();
        assert_eq!(st1.dehaze_airlight_misses, 1);
        assert_eq!(st1.dehaze_airlight_hits, 0);

        for amt in [55.0, 80.0, -40.0] {
            recipe.dehaze = Some(crate::recipe::Dehaze { amount: amt });
            engine.prepare_view(fmt, (160, 128), DevelopView::Fit, &recipe, MomentsQuality::Drag);
        }
        let st2 = engine.spatial_cache_stats();
        assert_eq!(st2.dehaze_airlight_misses, 1, "dragging Dehaze must perform 0 extra airlight readbacks");
        assert_eq!(st2.dehaze_airlight_hits, 3);

        // Verify strict CPU/GPU parity <= 1/255 on a cache-hit dragged Dehaze state!
        recipe.dehaze = Some(crate::recipe::Dehaze { amount: 65.0 });
        let (gpu_tiles, _) = engine.export_tiled(&recipe).expect("dehaze export");
        let gpu_px = gpu_tiles.to_rgba_f32();
        let (cpu_px, _, _) = crate::cpu::render_cpu_with_context(
            &src,
            w,
            h,
            &recipe,
            MomentsQuality::Full,
            crate::cpu::DevelopContext::default(),
        );
        let mut max_diff = 0.0f32;
        for (g, c) in gpu_px.iter().zip(&cpu_px) {
            for ch in 0..3 {
                let gd = crate::tiles::linear_to_srgb(g[ch].clamp(0.0, 1.0));
                let cd = crate::tiles::linear_to_srgb(c[ch].clamp(0.0, 1.0));
                max_diff = max_diff.max((gd - cd).abs());
            }
        }
        assert!(max_diff <= 1.0 / 255.0, "cached Dehaze GPU/CPU diff {max_diff} > 1/255");
    }

    #[test]
    fn load_rgba8_srgb_gpu_matches_cpu_srgb_to_linear_across_all_256_values() {
        let gpu = match mirume_gpu::GpuContext::new_headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU adapter, skipping load_rgba8_srgb parity test: {e}");
                return;
            }
        };
        let (w, h) = (256u32, 4u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = x as u8;
                let g = (255 - x) as u8;
                let b = ((x * 3 + y * 17) & 255) as u8;
                let a = ((x + y * 63) & 255) as u8;
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }

        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba8_srgb(w, h, &rgba, 1);
        let src_tex = &engine.active.as_ref().expect("active image").source;
        let gpu_px = engine.readback_texture_rgba_f32(src_tex, w, h).expect("readback source");

        let mut max_lin_diff = 0.0f32;
        let mut max_srgb_lsb = 0.0f32;
        let mut max_u8_diff = 0u8;
        for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
            let expected = [
                half::f16::from_bits(f32_to_f16(crate::tiles::srgb_to_linear(f32::from(px[0]) / 255.0))).to_f32(),
                half::f16::from_bits(f32_to_f16(crate::tiles::srgb_to_linear(f32::from(px[1]) / 255.0))).to_f32(),
                half::f16::from_bits(f32_to_f16(crate::tiles::srgb_to_linear(f32::from(px[2]) / 255.0))).to_f32(),
                half::f16::from_bits(f32_to_f16(f32::from(px[3]) / 255.0)).to_f32(),
            ];
            let got = gpu_px[i];
            for c in 0..4 {
                max_lin_diff = max_lin_diff.max((got[c] - expected[c]).abs());
            }
            for c in 0..3 {
                let sg = crate::tiles::linear_to_srgb(got[c].clamp(0.0, 1.0)) * 255.0;
                let se = crate::tiles::linear_to_srgb(expected[c].clamp(0.0, 1.0)) * 255.0;
                max_srgb_lsb = max_srgb_lsb.max((sg - se).abs());
                let round_got = sg.round().clamp(0.0, 255.0) as u8;
                max_u8_diff = max_u8_diff.max(round_got.abs_diff(px[c]));
            }
        }
        assert!(
            max_lin_diff <= 1e-3 && max_srgb_lsb < 0.5 && max_u8_diff == 0,
            "GPU Rgba8UnormSrgb load mismatch: max_lin_diff={max_lin_diff}, max_srgb_lsb={max_srgb_lsb}, max_u8_diff={max_u8_diff}"
        );
    }

    #[test]
    fn double_buffered_async_histogram_matches_sync_histogram() {
        let gpu = match mirume_gpu::GpuContext::new_headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU adapter, skipping async histogram test: {e}");
                return;
            }
        };
        let (w, h) = (160u32, 128u32);
        let src = crate::cpu::generate_synthetic_target(w, h);
        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba_f32(w, h, &src, 1);

        let recipes = [
            EditRecipe {
                exposure: Some(crate::recipe::Exposure { exposure: 0.4, ..Default::default() }),
                ..Default::default()
            },
            EditRecipe {
                color_balance: Some(crate::recipe::ColorBalance {
                    midtones: crate::recipe::ColorBalanceZone::new(45.0, 30.0, 0.0, 0.0),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ];

        for (idx, recipe) in recipes.iter().enumerate() {
            let sync_h = engine.compute_histogram(recipe).expect("sync histogram");
            let tag = (idx as u64) + 1;
            assert!(engine.begin_histogram_readback(recipe, tag));
            assert!(engine.has_pending_histogram_readback());

            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            let async_res = loop {
                if let Some(res) = engine.poll_histogram_readback() {
                    break res;
                }
                assert!(Instant::now() < deadline, "async histogram never completed");
                std::thread::sleep(std::time::Duration::from_millis(1));
            };
            assert_eq!(async_res.0, tag);
            assert_eq!(async_res.1.r, sync_h.r);
            assert_eq!(async_res.1.g, sync_h.g);
            assert_eq!(async_res.1.b, sync_h.b);
            assert_eq!(async_res.1.luma, sync_h.luma);
            assert!(!engine.has_pending_histogram_readback());
        }
    }

    #[test]
    fn reload_rgba16f_texture_in_place_reuses_allocations_and_updates_pixels() {
        let gpu = match mirume_gpu::GpuContext::new_headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU adapter, skipping in-place reload test: {e}");
                return;
            }
        };
        let (w, h) = (128u32, 96u32);
        let make_frame = |val: [f32; 4]| -> wgpu::Texture {
            let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("video frame f16"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let f16_px: Vec<u16> = (0..(w as usize * h as usize))
                .flat_map(|_| [f32_to_f16(val[0]), f32_to_f16(val[1]), f32_to_f16(val[2]), f32_to_f16(val[3])])
                .collect();
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&f16_px),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 8),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            tex
        };

        let frame1 = make_frame([0.10, 0.20, 0.30, 1.0]);
        let frame2 = make_frame([0.50, 0.25, 0.12, 1.0]);

        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.reload_rgba16f_texture_in_place(&frame1, w, h, 1);
        let src_tex_1 = engine.active.as_ref().expect("active").source.clone();
        let guided_tex_1 = engine.active.as_ref().expect("active").guided.textures[0].clone();
        let llap_tex_1 = engine.active.as_ref().expect("active").llap.collapse_pyr[0].clone();

        let recipe = EditRecipe {
            exposure: Some(crate::recipe::Exposure { exposure: 0.5, ..Default::default() }),
            ..Default::default()
        };
        let graded1 = engine
            .render_graded_frame_rgba16f(w, h, &recipe, MomentsQuality::Full)
            .expect("graded1")
            .clone();
        let px1 = engine.readback_texture_rgba_f32(&graded1, w, h).expect("rb1");

        // Reload frame 2 with identical dimensions: MUST reuse source, guided, and llap textures in-place!
        engine.reload_rgba16f_texture_in_place(&frame2, w, h, 1);
        assert_eq!(engine.active.as_ref().expect("active").source, src_tex_1);
        assert_eq!(engine.active.as_ref().expect("active").guided.textures[0], guided_tex_1);
        assert_eq!(engine.active.as_ref().expect("active").llap.collapse_pyr[0], llap_tex_1);

        let graded2 = engine
            .render_graded_frame_rgba16f(w, h, &recipe, MomentsQuality::Full)
            .expect("graded2")
            .clone();
        let px2 = engine.readback_texture_rgba_f32(&graded2, w, h).expect("rb2");

        // Frame 2 red channel (~0.5 * sqrt(2) = 0.707) must differ cleanly from frame 1 (~0.1 * sqrt(2) = 0.141).
        assert!((px1[0][0] - 0.10 * 0.5f32.exp2()).abs() < 0.01, "got {}", px1[0][0]);
        assert!((px2[0][0] - 0.50 * 0.5f32.exp2()).abs() < 0.01, "got {}", px2[0][0]);
    }

    #[test]
    fn double_buffered_multi_chunk_export_tiled_matches_cpu_within_one_lsb() {
        let gpu = match mirume_gpu::GpuContext::new_headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU adapter, skipping multi-chunk export test: {e}");
                return;
            }
        };
        // Width > 2048 forces at least 2 chunks, exercising the double-buffered staging overlap path!
        let (w, h) = (2100u32, 280u32);
        let src = crate::cpu::generate_synthetic_target(w, h);
        let tiles_in = TileImage::from_rgba_f32(w, h, &src);
        let recipe = EditRecipe {
            exposure: Some(crate::recipe::Exposure {
                exposure: 0.35,
                contrast: 15.0,
                brightness: 10.0,
                saturation: 12.0,
            }),
            ..Default::default()
        };

        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba_f32(w, h, &src, 1);
        let (gpu_tiles, stats) = engine.export_tiled(&recipe).expect("gpu export_tiled");
        assert_eq!((gpu_tiles.width(), gpu_tiles.height()), (w, h));
        assert_eq!(stats.tiles as usize, gpu_tiles.tile_count());

        let cpu_tiles = crate::cpu::render_cpu_tiled(&tiles_in, &recipe, MomentsQuality::Full);
        let gpu_u8 = gpu_tiles.to_rgba8_srgb();
        let cpu_u8 = cpu_tiles.to_rgba8_srgb();
        let mut max_diff = 0u8;
        let mut worst = (0usize, 0usize, [0u8; 4], [0u8; 4]);
        for y in 0..h as usize {
            for x in 0..w as usize {
                let i = (y * w as usize + x) * 4;
                for c in 0..4 {
                    let d = gpu_u8[i + c].abs_diff(cpu_u8[i + c]);
                    if d > max_diff {
                        max_diff = d;
                        worst = (
                            x,
                            y,
                            [gpu_u8[i], gpu_u8[i + 1], gpu_u8[i + 2], gpu_u8[i + 3]],
                            [cpu_u8[i], cpu_u8[i + 1], cpu_u8[i + 2], cpu_u8[i + 3]],
                        );
                    }
                }
            }
        }
        assert!(
            max_diff <= 1,
            "double-buffered multi-chunk export max_diff={max_diff} > 1 LSB at ({}, {}): gpu={:?} cpu={:?}",
            worst.0,
            worst.1,
            worst.2,
            worst.3
        );
    }
}
