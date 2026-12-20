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

mod core_stages;
mod extended_graph;
mod pipelines;
mod readback;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mirume_gpu::wgpu;
use mirume_raw::{DngFixVignetteRadial, DngWarpRectilinear};

use crate::base_curve::BaseLut;
use crate::compositor::{CompositorStats, LayerCompositor, MaskOverlayConfig};
use crate::cpu::MomentsQuality;
use crate::lut::LutResolver;
use crate::masks::ExternalMaskProvider;
use crate::optics::{DngOptics, OpticsUniforms};
use crate::params::{DevelopUniforms, LLAP_SAMPLES};
use crate::pointwise::{COLOR_LUT_LEN, PointwiseUniforms, TONE_LUT_1024_LEN};
use crate::retouch::RetouchGpuProcessor;
use crate::spatial::{ChromaNoiseModel, NoiseModel, SpatialCacheStats};

pub use pipelines::DevelopPipelines;
use pipelines::{MAX_IDLE_POOL_BYTES, TONALITY_PROXY_MAX, TonalityReduceUniforms, storage_tex};
use readback::make_async_hist_slot;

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


