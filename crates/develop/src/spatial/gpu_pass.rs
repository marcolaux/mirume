//! GPU Stage 2A/2B spatial pipelines (`SpatialGpuPass`), scratch texture pool,
//! batched readbacks, uniform packing, and core separable filter dispatchers.

use mirume_gpu::wgpu;

use super::dehaze::DehazeAirlightEntry;
use super::noise::{ChromaNoiseModel, NoiseModel, NrModelCache};
use super::{SPATIAL_WGSL, SpatialUniforms, spatial_wgsl_with_storage};

pub(super) fn make_storage_tex_fmt(
    device: &wgpu::Device,
    label: &str,
    w: u32,
    h: u32,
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

pub(super) fn make_storage_tex(
    device: &wgpu::Device,
    label: &str,
    w: u32,
    h: u32,
    extra: wgpu::TextureUsages,
) -> wgpu::Texture {
    make_storage_tex_fmt(device, label, w, h, wgpu::TextureFormat::Rgba32Float, extra)
}

/// Telemetry for cached spatial measurements (NR noise models and Dehaze airlight).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpatialCacheStats {
    pub nr_luma_model_hits: u64,
    pub nr_luma_model_misses: u64,
    pub nr_chroma_model_hits: u64,
    pub nr_chroma_model_misses: u64,
    pub dehaze_airlight_hits: u64,
    pub dehaze_airlight_misses: u64,
}

/// Copies a batch of equal-sized `Rgba32Float` stats textures into a single staging
/// buffer inside `enc`, submits once, and performs a single `device.poll(Wait)`.
pub(super) fn read_rgba32f_batch<const N: usize>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut enc: wgpu::CommandEncoder,
    textures: &[wgpu::Texture; N],
    w: u32,
    h: u32,
) -> [Vec<[f32; 4]>; N] {
    let row_bytes = (w * 16).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let slice_bytes = u64::from(row_bytes) * u64::from(h);
    let total_bytes = slice_bytes * (N as u64);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spatial batch readback"),
        size: total_bytes.max(16),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for (i, tex) in textures.iter().enumerate() {
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: slice_bytes * (i as u64),
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
    queue.submit([enc.finish()]);
    let slice = buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map spatial batch readback"));
    let _ = device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
    let out = {
        let mapped = slice.get_mapped_range().expect("mapped spatial batch readback");
        std::array::from_fn(|i| {
            let start = (slice_bytes * (i as u64)) as usize;
            let end = start + slice_bytes as usize;
            let mut v = Vec::with_capacity((w * h) as usize);
            for row in mapped[start..end].chunks(row_bytes as usize).take(h as usize) {
                v.extend_from_slice(bytemuck::cast_slice::<u8, [f32; 4]>(&row[..(w * 16) as usize]));
            }
            v
        })
    };
    buf.unmap();
    out
}

pub(super) fn make_uniform_buf(device: &wgpu::Device, queue: &wgpu::Queue, u: &SpatialUniforms) -> wgpu::Buffer {
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spatial uniform"),
        size: std::mem::size_of::<SpatialUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buf, 0, bytemuck::bytes_of(u));
    buf
}

pub(super) fn view(tex: &wgpu::Texture) -> wgpu::TextureView {
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

type ScratchPoolKey = (u32, u32, wgpu::TextureFormat, wgpu::TextureUsages);
type ScratchPoolMap = std::collections::HashMap<ScratchPoolKey, Vec<wgpu::Texture>>;

/// GPU Stage 2A/2B spatial pipelines mirroring every CPU pass in `spatial`.
pub struct SpatialGpuPass {
    pub(super) downsample: wgpu::ComputePipeline,
    pub(super) gauss_h: wgpu::ComputePipeline,
    pub(super) gauss_v: wgpu::ComputePipeline,
    pub(super) box_h: wgpu::ComputePipeline,
    pub(super) box_v: wgpu::ComputePipeline,
    pub(super) erode_h: wgpu::ComputePipeline,
    pub(super) erode_v: wgpu::ComputePipeline,
    pub(super) display_luma: wgpu::ComputePipeline,
    pub(super) oklab_encode: wgpu::ComputePipeline,
    pub(super) edge_aware_h: wgpu::ComputePipeline,
    pub(super) edge_aware_v: wgpu::ComputePipeline,
    pub(super) atrous_plain_h_r32: wgpu::ComputePipeline,
    pub(super) atrous_plain_v_r32: wgpu::ComputePipeline,
    pub(super) atrous_plain_h_f32: wgpu::ComputePipeline,
    pub(super) atrous_plain_v_f32: wgpu::ComputePipeline,
    pub(super) dark_channel: wgpu::ComputePipeline,
    pub(super) dehaze_airlight_bins: wgpu::ComputePipeline,
    pub(super) dehaze_guide_moments: wgpu::ComputePipeline,
    pub(super) dehaze_guide_coef: wgpu::ComputePipeline,
    pub(super) dehaze_apply_f16: wgpu::ComputePipeline,
    pub(super) adaptive_spread: wgpu::ComputePipeline,
    pub(super) adaptive_tone_apply: wgpu::ComputePipeline,
    pub(super) structure_moments: wgpu::ComputePipeline,
    pub(super) structure_coef: wgpu::ComputePipeline,
    pub(super) structure_smooth: wgpu::ComputePipeline,
    pub(super) monochrome_structure_apply: wgpu::ComputePipeline,
    pub(super) anscombe_fwd_r32: wgpu::ComputePipeline,
    pub(super) nr_band_stats: wgpu::ComputePipeline,
    pub(super) nr_band_shrink_r32: wgpu::ComputePipeline,
    pub(super) nr_luma_reconstruct_f32: wgpu::ComputePipeline,
    pub(super) nr_luma_reconstruct_f16: wgpu::ComputePipeline,
    pub(super) cnr_opponent_f32: wgpu::ComputePipeline,
    pub(super) cnr_stats: wgpu::ComputePipeline,
    pub(super) cnr_shrink_f32: wgpu::ComputePipeline,
    pub(super) cnr_reconstruct_f16: wgpu::ComputePipeline,
    pub(super) moire_apply: wgpu::ComputePipeline,
    pub(super) sharpen_apply: wgpu::ComputePipeline,
    pub(super) purple_fringe_apply: wgpu::ComputePipeline,
    pub(super) clarity_apply: wgpu::ComputePipeline,
    /// Bounded pool of reusable scratch textures keyed by `(w, h, format, extra_usage)`
    /// so heavy spatial passes (NR, Moiré, Clarity, Structure) avoid allocating gigabytes
    /// of transient textures every drag frame.
    scratch_pool: std::sync::Mutex<ScratchPoolMap>,
    /// Cached host-readable `(NoiseModel, ChromaNoiseModel)` keyed independently so
    /// `NoiseModel` is keyed by `(input_key, w, h)` while `ChromaNoiseModel` (measured
    /// on the luma-denoised result) is keyed by `(input_key, w, h, lum_bits, detail_bits)`.
    pub(super) nr_model_cache: std::sync::Mutex<NrModelCache>,
    /// Cached Dehaze atmospheric airlight + eroded proxy dark channel keyed by pre-dehaze input + gain.
    pub(super) dehaze_cache: std::sync::Mutex<Option<DehazeAirlightEntry>>,
    pub(super) cache_stats: std::sync::Mutex<SpatialCacheStats>,
}

impl SpatialGpuPass {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop spatial"),
            source: wgpu::ShaderSource::Wgsl(SPATIAL_WGSL.into()),
        });
        let r32_src = spatial_wgsl_with_storage("r32float");
        let module_r32 = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop spatial r32f"),
            source: wgpu::ShaderSource::Wgsl(r32_src.into()),
        });
        let f16_src = spatial_wgsl_with_storage("rgba16float");
        let module_f16 = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop spatial f16"),
            source: wgpu::ShaderSource::Wgsl(f16_src.into()),
        });
        let mk = |m: &wgpu::ShaderModule, entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: m,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let p = |entry: &str| mk(&module, entry);
        let p_r32 = |entry: &str| mk(&module_r32, entry);
        let p_f16 = |entry: &str| mk(&module_f16, entry);
        Self {
            downsample: p("downsample_rgba"),
            gauss_h: p("gauss_h"),
            gauss_v: p("gauss_v"),
            box_h: p("box_h"),
            box_v: p("box_v"),
            erode_h: p("erode_h"),
            erode_v: p("erode_v"),
            display_luma: p("display_luma"),
            oklab_encode: p("oklab_encode"),
            edge_aware_h: p("edge_aware_h"),
            edge_aware_v: p("edge_aware_v"),
            atrous_plain_h_r32: p_r32("atrous_plain_h"),
            atrous_plain_v_r32: p_r32("atrous_plain_v"),
            atrous_plain_h_f32: p("atrous_plain_h"),
            atrous_plain_v_f32: p("atrous_plain_v"),
            dark_channel: p("dark_channel"),
            dehaze_airlight_bins: p("dehaze_airlight_bins"),
            dehaze_guide_moments: p("dehaze_guide_moments"),
            dehaze_guide_coef: p("dehaze_guide_coef"),
            dehaze_apply_f16: p_f16("dehaze_apply"),
            adaptive_spread: p("adaptive_spread"),
            adaptive_tone_apply: p("adaptive_tone_apply"),
            structure_moments: p("structure_moments"),
            structure_coef: p("structure_coef"),
            structure_smooth: p("structure_smooth"),
            monochrome_structure_apply: p("monochrome_structure_apply"),
            anscombe_fwd_r32: p_r32("anscombe_fwd"),
            nr_band_stats: p("nr_band_stats"),
            nr_band_shrink_r32: p_r32("nr_band_shrink"),
            nr_luma_reconstruct_f32: p("nr_luma_reconstruct"),
            nr_luma_reconstruct_f16: p_f16("nr_luma_reconstruct"),
            cnr_opponent_f32: p("cnr_opponent"),
            cnr_stats: p("cnr_stats"),
            cnr_shrink_f32: p("cnr_shrink"),
            cnr_reconstruct_f16: p_f16("cnr_reconstruct"),
            moire_apply: p("moire_apply"),
            sharpen_apply: p("sharpen_apply"),
            purple_fringe_apply: p("purple_fringe_apply"),
            clarity_apply: p("clarity_apply"),
            scratch_pool: std::sync::Mutex::new(std::collections::HashMap::new()),
            nr_model_cache: std::sync::Mutex::new(NrModelCache::default()),
            dehaze_cache: std::sync::Mutex::new(None),
            cache_stats: std::sync::Mutex::new(SpatialCacheStats::default()),
        }
    }

    pub fn cache_stats(&self) -> SpatialCacheStats {
        self.cache_stats.lock().map(|s| *s).unwrap_or_default()
    }

    /// Returns the most recently cached host-readable `(NoiseModel, ChromaNoiseModel)`.
    pub fn cached_nr_models(&self) -> (Option<NoiseModel>, Option<ChromaNoiseModel>) {
        self.nr_model_cache
            .lock()
            .ok()
            .map(|g| (g.luma.map(|(_, m)| m), g.chroma.map(|(_, m)| m)))
            .unwrap_or((None, None))
    }

    /// Drops cached NR models, Dehaze airlight proxies, and pooled scratch textures
    /// (called when unloading or switching images).
    pub fn clear_caches(&self) {
        if let Ok(mut g) = self.nr_model_cache.lock() {
            *g = NrModelCache::default();
        }
        if let Ok(mut g) = self.dehaze_cache.lock() {
            *g = None;
        }
        if let Ok(mut pool) = self.scratch_pool.lock() {
            pool.clear();
        }
    }

    pub(super) fn acquire_scratch_fmt(
        &self,
        device: &wgpu::Device,
        label: &str,
        w: u32,
        h: u32,
        format: wgpu::TextureFormat,
        extra: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        if let Ok(mut pool) = self.scratch_pool.lock()
            && let Some(vec) = pool.get_mut(&(w, h, format, extra))
            && let Some(tex) = vec.pop()
        {
            return tex;
        }
        make_storage_tex_fmt(device, label, w, h, format, extra)
    }

    pub(super) fn recycle_scratch_fmt(
        &self,
        tex: wgpu::Texture,
        w: u32,
        h: u32,
        format: wgpu::TextureFormat,
        extra: wgpu::TextureUsages,
    ) {
        if let Ok(mut pool) = self.scratch_pool.lock() {
            // Keep pool bounded and evict stale dimensions so switching photos never retains old VRAM.
            let total: usize = pool.values().map(Vec::len).sum();
            if total >= 8 && !pool.contains_key(&(w, h, format, extra)) {
                pool.retain(|&(pw, ph, _, _), _| pw == w && ph == h);
            }
            let bucket = pool.entry((w, h, format, extra)).or_default();
            if bucket.len() < 4 {
                bucket.push(tex);
            }
        }
    }

    pub(super) fn acquire_scratch(
        &self,
        device: &wgpu::Device,
        label: &str,
        w: u32,
        h: u32,
        extra: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        self.acquire_scratch_fmt(device, label, w, h, wgpu::TextureFormat::Rgba32Float, extra)
    }

    pub(super) fn recycle_scratch(&self, tex: wgpu::Texture, w: u32, h: u32, extra: wgpu::TextureUsages) {
        self.recycle_scratch_fmt(tex, w, h, wgpu::TextureFormat::Rgba32Float, extra)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        pipe: &wgpu::ComputePipeline,
        u: &SpatialUniforms,
        inputs: &[(u32, &wgpu::TextureView)],
        dst: &wgpu::TextureView,
        w: u32,
        h: u32,
    ) {
        let ubuf = make_uniform_buf(device, queue, u);
        let mut entries = Vec::with_capacity(inputs.len() + 2);
        entries.push(wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() });
        for &(slot, v) in inputs {
            entries.push(wgpu::BindGroupEntry { binding: slot, resource: wgpu::BindingResource::TextureView(v) });
        }
        entries.push(wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(dst) });
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipe.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_gauss_aniso(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        sigma_x: f32,
        sigma_y: f32,
        mirror: bool,
    ) -> wgpu::Texture {
        let tmp = self.acquire_scratch(device, "sp gauss tmp", w, h, wgpu::TextureUsages::empty());
        let dst = make_storage_tex(device, "sp gauss dst", w, h, wgpu::TextureUsages::empty());
        let m_flag = if mirror { 1.0 } else { 0.0 };
        let u_h = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [sigma_x.max(0.1), m_flag, 0.0, 0.0],
            ..Default::default()
        };
        let u_v = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [sigma_y.max(0.1), m_flag, 0.0, 0.0],
            ..Default::default()
        };
        let tv = view(&tmp);
        let dv = view(&dst);
        Self::dispatch(device, queue, enc, &self.gauss_h, &u_h, &[(1, src)], &tv, w, h);
        Self::dispatch(device, queue, enc, &self.gauss_v, &u_v, &[(1, &tv)], &dv, w, h);
        drop(tv);
        self.recycle_scratch(tmp, w, h, wgpu::TextureUsages::empty());
        dst
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_gauss_pyramid(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        sigma: f32,
        mirror: bool,
    ) -> (wgpu::Texture, u32, u32) {
        if sigma <= 20.0 || w.min(h) < 32 {
            return (self.run_gauss_aniso(device, queue, enc, src, w, h, sigma, sigma, mirror), w, h);
        }
        let mut cw = w;
        let mut ch = h;
        let mut cur_tex: Option<wgpu::Texture> = None;
        while sigma * (cw.max(ch) as f32 / w.max(h).max(1) as f32) > 20.0 && cw.min(ch) >= 32 {
            let nw = cw.div_ceil(2).max(1);
            let nh = ch.div_ceil(2).max(1);
            let next = match &cur_tex {
                None => self.run_downsample(device, queue, enc, src, cw, ch, nw, nh),
                Some(t) => {
                    let tv = view(t);
                    self.run_downsample(device, queue, enc, &tv, cw, ch, nw, nh)
                }
            };
            cur_tex = Some(next);
            cw = nw;
            ch = nh;
        }
        let sx = sigma * (cw as f32 / w.max(1) as f32);
        let sy = sigma * (ch as f32 / h.max(1) as f32);
        let blurred = match &cur_tex {
            None => self.run_gauss_aniso(device, queue, enc, src, cw, ch, sx, sy, mirror),
            Some(t) => {
                let tv = view(t);
                self.run_gauss_aniso(device, queue, enc, &tv, cw, ch, sx, sy, mirror)
            }
        };
        (blurred, cw, ch)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_gauss(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        sigma: f32,
        mirror: bool,
    ) -> wgpu::Texture {
        if sigma <= 20.0 || w.min(h) < 32 {
            return self.run_gauss_aniso(device, queue, enc, src, w, h, sigma, sigma, mirror);
        }
        let (blurred, bw, bh) = self.run_gauss_pyramid(device, queue, enc, src, w, h, sigma, mirror);
        if bw == w && bh == h {
            blurred
        } else {
            let bv = view(&blurred);
            self.run_downsample(device, queue, enc, &bv, bw, bh, w, h)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_box(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        radius: i32,
    ) -> wgpu::Texture {
        let tmp = make_storage_tex(device, "sp box tmp", w, h, wgpu::TextureUsages::empty());
        let dst = make_storage_tex(device, "sp box dst", w, h, wgpu::TextureUsages::empty());
        let u = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [radius.clamp(1, 64) as f32, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        let tv = view(&tmp);
        let dv = view(&dst);
        Self::dispatch(device, queue, enc, &self.box_h, &u, &[(1, src)], &tv, w, h);
        Self::dispatch(device, queue, enc, &self.box_v, &u, &[(1, &tv)], &dv, w, h);
        dst
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_downsample(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        sw: u32,
        sh: u32,
        dw: u32,
        dh: u32,
    ) -> wgpu::Texture {
        let dst = make_storage_tex(device, "sp proxy", dw, dh, wgpu::TextureUsages::COPY_SRC);
        let u = SpatialUniforms { dims: [sw as f32, sh as f32, dw as f32, dh as f32], ..Default::default() };
        let dv = view(&dst);
        Self::dispatch(device, queue, enc, &self.downsample, &u, &[(1, src)], &dv, dw, dh);
        dst
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_edge_aware_step(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        step: i32,
        t0: f32,
        t1: f32,
    ) -> wgpu::Texture {
        let tmp = make_storage_tex(device, "sp ea tmp", w, h, wgpu::TextureUsages::empty());
        let dst = make_storage_tex(device, "sp ea dst", w, h, wgpu::TextureUsages::empty());
        let u = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [step as f32, t0, t1, 0.0],
            ..Default::default()
        };
        let tv = view(&tmp);
        let dv = view(&dst);
        Self::dispatch(device, queue, enc, &self.edge_aware_h, &u, &[(1, src)], &tv, w, h);
        Self::dispatch(device, queue, enc, &self.edge_aware_v, &u, &[(1, &tv)], &dv, w, h);
        dst
    }
}
