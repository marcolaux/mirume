//! Edit-engine spike: one local-tone operator (base compression + clarity) on a
//! 100 MP scene-linear image, the way report 02 proposes.
//!
//! - The source is 11648 × 8736 `Rgba16Float` (a GFX100 frame) with a mip chain.
//! - The edge-aware base is a guided filter on log luminance, computed on a
//!   ~1.5K proxy (a mip level) only when a parameter that shapes it changes.
//! - Every pixel that is shown, exported or compared evaluates the base as
//!   `a·I + b`, with `(a, b)` bilinearly upsampled from the proxy and `I` that
//!   pixel's own log luminance, so edges stay sharp at any resolution.
//! - The view runs only for display pixels; the export runs the same `develop`
//!   function over the full frame in tiles.

use bytemuck::{Pod, Zeroable};

pub const WIDTH: u32 = 11648;
pub const HEIGHT: u32 = 8736;
const LEVELS: u32 = 6;
const TILE: u32 = 2048;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Base {
    /// Edge-aware: a guided filter.
    Guided,
    /// A plain box blur of the same radius, for comparison: it halos.
    Blur,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub wb: [f32; 3],
    pub exposure: f32,
    /// Detail gain: 0 leaves it, 1 doubles it, −1 removes it.
    pub clarity: f32,
    /// Pulls the base toward mid-grey: 0 none, 1 flat.
    pub compress: f32,
    pub saturation: f32,
    pub contrast: f32,
    /// Base radius in source pixels.
    pub radius: f32,
    /// Variance (stops²) that counts as an edge rather than texture.
    pub eps: f32,
    pub base: Base,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            wb: [1.0; 3],
            exposure: 0.0,
            clarity: 0.0,
            compress: 0.0,
            saturation: 1.0,
            contrast: 1.0,
            radius: 256.0,
            eps: 0.05,
            base: Base::Guided,
        }
    }
}

impl Params {
    fn base_key(&self) -> [u32; 6] {
        [
            self.wb[0].to_bits(),
            self.wb[1].to_bits(),
            self.wb[2].to_bits(),
            self.radius.to_bits(),
            self.eps.to_bits(),
            (self.base == Base::Blur) as u32,
        ]
    }
}

#[derive(Clone, Copy, Debug)]
pub enum View {
    /// The whole frame, letterboxed.
    Fit,
    /// One source pixel per target pixel, `origin` at the top left.
    Actual { origin: [f32; 2] },
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuParams {
    v: [[f32; 4]; 6],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuGuided {
    wb: [f32; 4],
    g: [f32; 4],
}

fn level_size(level: u32) -> (u32, u32) {
    ((WIDTH >> level).max(1), (HEIGHT >> level).max(1))
}

fn groups(w: u32, h: u32) -> (u32, u32) {
    (w.div_ceil(16), h.div_ceil(16))
}

/// GPU time per labelled pass, from timestamp queries.
struct Timer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    period_ns: f32,
    labels: Vec<&'static str>,
}

const QUERIES: u32 = 128;

impl Timer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Timer {
        Timer {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: QUERIES,
            }),
            resolve: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamp resolve"),
                size: QUERIES as u64 * 8,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            read: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamp read"),
                size: QUERIES as u64 * 8,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            period_ns: queue.get_timestamp_period(),
            labels: Vec::new(),
        }
    }

    /// Reserves a begin/end pair for a pass.
    fn pair(&mut self, label: &'static str) -> Option<(u32, u32)> {
        let n = self.labels.len() as u32;
        if (n + 1) * 2 > QUERIES {
            return None;
        }
        self.labels.push(label);
        Some((n * 2, n * 2 + 1))
    }
}

/// The guided filter at one resolution.
struct GuidedSet {
    size: (u32, u32),
    /// This resolution's pixels per source pixel.
    scale: f32,
    level: u32,
    full_moments: bool,
    /// 0..2 scratch and the (a, b) result in 2; 3 holds the moments
    /// (mean I, mean I²), which depend on white balance only.
    textures: Vec<wgpu::Texture>,
    uniform: wgpu::Buffer,
    groups: Vec<wgpu::BindGroup>,
    /// White balance the moments in texture 3 were computed for.
    moments_wb: std::cell::Cell<Option<[u32; 3]>>,
    /// Two-stage moments for proxies coarser than level 2: full resolution ->
    /// 4×4 blocks at level 2 (this texture), then -> this level. Many short
    /// threads instead of few long ones.
    stage: Option<(wgpu::Texture, [wgpu::BindGroup; 2])>,
}

impl GuidedSet {
    fn needs_moments(&self, wb: [f32; 3]) -> bool {
        self.moments_wb.get() != Some(wb.map(f32::to_bits))
    }
}

pub struct Engine {
    device: wgpu::Device,
    queue: wgpu::Queue,
    source: wgpu::Texture,
    source_all: wgpu::TextureView,
    sampler: wgpu::Sampler,
    proxy_level: u32,
    proxy: GuidedSet,
    params: Params,
    base_key: Option<[u32; 6]>,
    params_buffer: wgpu::Buffer,
    debug_pipeline: wgpu::ComputePipeline,
    mip_pipeline: wgpu::ComputePipeline,
    guided: [wgpu::ComputePipeline; 6],
    /// Proxy moments from full resolution (true) or from the mip (false).
    full_moments: bool,
    export_pipeline: wgpu::ComputePipeline,
    quality_pipeline: wgpu::ComputePipeline,
    views: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline, wgpu::BindGroup)>,
    tile: wgpu::Texture,
    timer: Option<Timer>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ExportStats {
    pub tiles: u32,
    pub wall_ms: f64,
    pub gpu_ms: f64,
}

fn compute(device: &wgpu::Device, source: &str, entry: &str) -> wgpu::ComputePipeline {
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

fn storage_texture(device: &wgpu::Device, label: &str, (w, h): (u32, u32), format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        texture_binding_view_dimension: None,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn view_of(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn bind(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, entries: &[(u32, wgpu::BindingResource)]) -> wgpu::BindGroup {
    let entries: Vec<wgpu::BindGroupEntry> = entries
        .iter()
        .map(|(binding, resource)| wgpu::BindGroupEntry { binding: *binding, resource: resource.clone() })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
}

impl Engine {
    /// The features the host should request when the adapter has them.
    pub fn wanted_features() -> wgpu::Features {
        wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::FLOAT32_FILTERABLE
    }

    pub fn new(device: wgpu::Device, queue: wgpu::Queue, proxy_level: u32, full_moments: bool) -> Engine {
        let common = include_str!("shaders/common.wgsl");
        let debug_pipeline = compute(&device, include_str!("shaders/debug.wgsl"), "main");
        let mip_pipeline = compute(&device, include_str!("shaders/mip.wgsl"), "main");
        let guided_src = include_str!("shaders/guided.wgsl");
        let guided = [
            compute(&device, guided_src, "prep"),
            compute(&device, guided_src, "box_h"),
            compute(&device, guided_src, "box_v"),
            compute(&device, guided_src, "coef"),
            compute(&device, guided_src, "prep_full"),
            compute(&device, guided_src, "reduce"),
        ];
        let export_pipeline = compute(&device, &format!("{common}\n{}", include_str!("shaders/export.wgsl")), "main");
        let quality_pipeline = compute(&device, &format!("{common}\n{}", include_str!("shaders/quality.wgsl")), "main");

        let source = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("source"),
            size: wgpu::Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
            mip_level_count: LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let source_all = view_of(&source);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("source"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("params"),
            size: std::mem::size_of::<GpuParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tile = storage_texture(&device, "export tile", (TILE, TILE), wgpu::TextureFormat::Rgba16Float);
        let timer = device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            .then(|| Timer::new(&device, &queue));
        let proxy = Self::guided_set(&device, &guided, &source, proxy_level, full_moments);
        Engine {
            device,
            queue,
            source,
            source_all,
            sampler,
            proxy_level,
            proxy,
            params: Params::default(),
            base_key: None,
            params_buffer,
            debug_pipeline,
            mip_pipeline,
            guided,
            full_moments,
            export_pipeline,
            quality_pipeline,
            views: Vec::new(),
            tile,
            timer,
        }
    }

    pub fn proxy_size(&self) -> (u32, u32) {
        self.proxy.size
    }

    pub fn proxy_level(&self) -> u32 {
        self.proxy_level
    }

    pub fn has_timer(&self) -> bool {
        self.timer.is_some()
    }

    pub fn source_bytes() -> u64 {
        (0..LEVELS).map(|l| level_size(l)).map(|(w, h)| w as u64 * h as u64 * 8).sum()
    }

    fn guided_set(
        device: &wgpu::Device,
        guided: &[wgpu::ComputePipeline; 6],
        source: &wgpu::Texture,
        level: u32,
        full_moments: bool,
    ) -> GuidedSet {
        let size = level_size(level);
        let textures: Vec<wgpu::Texture> = (0..4)
            .map(|i| storage_texture(device, &format!("guided {level}.{i}"), size, wgpu::TextureFormat::Rgba32Float))
            .collect();
        let views: Vec<wgpu::TextureView> = textures.iter().map(view_of).collect();
        let input = source.create_view(&wgpu::TextureViewDescriptor {
            // EDIT_MOMENTS_LEVEL (experiment): take the proxy's moments from a
            // mip instead of full resolution, to price a cheaper white-balance
            // drag. Reference bases (level <= 2) always use full resolution.
            base_mip_level: if full_moments {
                std::env::var("EDIT_MOMENTS_LEVEL").ok().and_then(|v| v.parse().ok()).filter(|_| level > 2).unwrap_or(0)
            } else {
                level
            },
            mip_level_count: Some(1),
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("guided"),
            size: std::mem::size_of::<GpuGuided>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // prep: input -> 3 (only when WB changes); box_h: 3 -> 1; box_v: 1 -> 2;
        // coef: 2 -> 0; box_h: 0 -> 1; box_v: 1 -> 2.
        let plan: [(usize, &wgpu::TextureView, usize); 6] = [
            (if full_moments { 4 } else { 0 }, &input, 3),
            (1, &views[3], 1),
            (2, &views[1], 2),
            (3, &views[2], 0),
            (1, &views[0], 1),
            (2, &views[1], 2),
        ];
        let groups = plan
            .iter()
            .map(|(pipe, src, dst)| {
                bind(
                    device,
                    &guided[*pipe].get_bind_group_layout(0),
                    &[
                        (0, uniform.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(src)),
                        (2, wgpu::BindingResource::TextureView(&views[*dst])),
                    ],
                )
            })
            .collect();
        let two_stage = full_moments && level > 2 && std::env::var_os("EDIT_SINGLE_STAGE_MOMENTS").is_none();
        let stage = two_stage.then(|| {
            let texture = storage_texture(device, "moments stage", level_size(2), wgpu::TextureFormat::Rgba32Float);
            let stage_view = view_of(&texture);
            let prep = bind(
                device,
                &guided[4].get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&input)),
                    (2, wgpu::BindingResource::TextureView(&stage_view)),
                ],
            );
            // `reduce` does not read the uniform, so its layout has no binding 0.
            let reduce = bind(
                device,
                &guided[5].get_bind_group_layout(0),
                &[
                    (1, wgpu::BindingResource::TextureView(&stage_view)),
                    (2, wgpu::BindingResource::TextureView(&views[3])),
                ],
            );
            let groups = [prep, reduce];
            (texture, groups)
        });
        GuidedSet {
            size,
            scale: size.0 as f32 / WIDTH as f32,
            level,
            full_moments,
            textures,
            uniform,
            groups,
            moments_wb: std::cell::Cell::new(None),
            stage,
        }
    }

    /// Recomputes the base. The moments pass runs only when white balance
    /// changed; `ts_moments` / `ts_rest` time the two parts.
    fn run_guided(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        set: &GuidedSet,
        ts_moments: Option<(u32, u32)>,
        ts_rest: Option<(u32, u32)>,
    ) {
        let p = self.params;
        let g = GpuGuided {
            wb: [p.wb[0], p.wb[1], p.wb[2], 0.0],
            g: [
                (p.radius * set.scale).round().max(1.0),
                p.eps,
                if p.base == Base::Blur { 1.0 } else { 0.0 },
                (1u32 << set.level) as f32,
            ],
        };
        self.queue.write_buffer(&set.uniform, 0, bytemuck::bytes_of(&g));
        let tw = |ts: Option<(u32, u32)>| match (&self.timer, ts) {
            (Some(t), Some((b, e))) => Some(wgpu::ComputePassTimestampWrites {
                query_set: &t.set,
                beginning_of_pass_write_index: Some(b),
                end_of_pass_write_index: Some(e),
            }),
            _ => None,
        };
        let (gx, gy) = groups(set.size.0, set.size.1);
        let order = [if set.full_moments { 4usize } else { 0 }, 1, 2, 3, 1, 2];
        if set.needs_moments(p.wb) {
            let mut pass = encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("moments"), timestamp_writes: tw(ts_moments) });
            if let Some((texture, stage_groups)) = &set.stage {
                let s = texture.size();
                let (sx, sy) = groups(s.width, s.height);
                pass.set_pipeline(&self.guided[4]);
                pass.set_bind_group(0, &stage_groups[0], &[]);
                pass.dispatch_workgroups(sx, sy, 1);
                pass.set_pipeline(&self.guided[5]);
                pass.set_bind_group(0, &stage_groups[1], &[]);
                pass.dispatch_workgroups(gx, gy, 1);
            } else {
                pass.set_pipeline(&self.guided[order[0]]);
                pass.set_bind_group(0, &set.groups[0], &[]);
                pass.dispatch_workgroups(gx, gy, 1);
            }
            set.moments_wb.set(Some(p.wb.map(f32::to_bits)));
        }
        let mut pass =
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("guided"), timestamp_writes: tw(ts_rest) });
        let only: Option<usize> = std::env::var("EDIT_ONLY_STEP").ok().and_then(|v| v.parse().ok());
        for (step, pipe) in order.iter().enumerate().skip(1) {
            if only.is_some_and(|o| o != step) {
                continue;
            }
            pass.set_pipeline(&self.guided[*pipe]);
            pass.set_bind_group(0, &set.groups[step], &[]);
            match pipe {
                // box_h, box_v: one 256-wide workgroup per row / column segment.
                1 => pass.dispatch_workgroups(set.size.0.div_ceil(256), set.size.1, 1),
                2 => pass.dispatch_workgroups(set.size.1.div_ceil(256), set.size.0, 1),
                _ => pass.dispatch_workgroups(gx, gy, 1),
            }
        }
    }

    /// Draws the debug target and its mips. Returns wall milliseconds.
    pub fn generate_debug_image(&mut self) -> f64 {
        let started = std::time::Instant::now();
        let dims = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dims"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue
            .write_buffer(&dims, 0, bytemuck::cast_slice(&[WIDTH as f32, HEIGHT as f32, 0.0, 0.0]));
        let level_views: Vec<wgpu::TextureView> = (0..LEVELS)
            .map(|l| {
                self.source.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: l,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.debug_pipeline);
            let g = bind(
                &self.device,
                &self.debug_pipeline.get_bind_group_layout(0),
                &[(0, wgpu::BindingResource::TextureView(&level_views[0])), (1, dims.as_entire_binding())],
            );
            pass.set_bind_group(0, &g, &[]);
            let (gx, gy) = groups(WIDTH, HEIGHT);
            pass.dispatch_workgroups(gx, gy, 1);
            pass.set_pipeline(&self.mip_pipeline);
            for l in 1..LEVELS {
                let g = bind(
                    &self.device,
                    &self.mip_pipeline.get_bind_group_layout(0),
                    &[
                        (0, wgpu::BindingResource::TextureView(&level_views[l as usize - 1])),
                        (1, wgpu::BindingResource::TextureView(&level_views[l as usize])),
                    ],
                );
                pass.set_bind_group(0, &g, &[]);
                let (w, h) = level_size(l);
                let (gx, gy) = groups(w, h);
                pass.dispatch_workgroups(gx, gy, 1);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        started.elapsed().as_secs_f64() * 1000.0
    }

    pub fn params(&self) -> Params {
        self.params
    }

    pub fn set_params(&mut self, params: Params) {
        self.params = params;
    }

    fn gpu_params(&self, view: View, target: (u32, u32), mode_actual: bool) -> GpuParams {
        let p = self.params;
        let (tw, th) = (target.0 as f32, target.1 as f32);
        let (origin, scale) = match view {
            View::Fit => {
                let scale = (WIDTH as f32 / tw).max(HEIGHT as f32 / th);
                let ox = -(tw * scale - WIDTH as f32) / 2.0;
                let oy = -(th * scale - HEIGHT as f32) / 2.0;
                ([ox, oy], scale)
            }
            View::Actual { origin } => (origin, 1.0),
        };
        let lod = scale.log2().max(0.0);
        GpuParams {
            v: [
                [p.wb[0], p.wb[1], p.wb[2], 0.0],
                [p.exposure, p.clarity, p.compress, p.saturation],
                [p.contrast, 0.0, 0.0, 0.0],
                [WIDTH as f32, HEIGHT as f32, self.proxy.size.0 as f32, self.proxy.size.1 as f32],
                [origin[0], origin[1], scale, lod],
                [tw, th, if mode_actual { 1.0 } else { 0.0 }, 0.0],
            ],
        }
    }

    fn view_pipeline(&mut self, format: wgpu::TextureFormat) -> usize {
        if let Some(i) = self.views.iter().position(|v| v.0 == format) {
            return i;
        }
        let source = format!("{}\n{}", include_str!("shaders/common.wgsl"), include_str!("shaders/view.wgsl"));
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("view"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("view"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let ab = view_of(&self.proxy.textures[2]);
        let group = bind(
            &self.device,
            &pipeline.get_bind_group_layout(0),
            &[
                (0, self.params_buffer.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&self.source_all)),
                (2, wgpu::BindingResource::Sampler(&self.sampler)),
                (3, wgpu::BindingResource::TextureView(&ab)),
            ],
        );
        self.views.push((format, pipeline, group));
        self.views.len() - 1
    }

    /// Records one frame: the base if a parameter that shapes it changed, then
    /// the view. Returns whether the base was recomputed.
    pub fn encode_frame(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        view: View,
    ) -> bool {
        if let Some(t) = self.timer.as_mut() {
            t.labels.clear();
        }
        let key = self.params.base_key();
        let rebuild = self.base_key != Some(key);
        if rebuild {
            let tm = if self.proxy.needs_moments(self.params.wb) {
                self.timer.as_mut().and_then(|t| t.pair("moments"))
            } else {
                None
            };
            let ts = self.timer.as_mut().and_then(|t| t.pair("base"));
            self.run_guided(encoder, &self.proxy, tm, ts);
            self.base_key = Some(key);
        }
        let gp = self.gpu_params(view, size, matches!(view, View::Actual { .. }));
        self.queue.write_buffer(&self.params_buffer, 0, bytemuck::bytes_of(&gp));
        let index = self.view_pipeline(format);
        let ts = self.timer.as_mut().and_then(|t| t.pair("view"));
        let tw = match (&self.timer, ts) {
            (Some(t), Some((b, e))) => Some(wgpu::RenderPassTimestampWrites {
                query_set: &t.set,
                beginning_of_pass_write_index: Some(b),
                end_of_pass_write_index: Some(e),
            }),
            _ => None,
        };
        let (_, pipeline, group) = &self.views[index];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("view"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            timestamp_writes: tw,
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
        rebuild
    }

    /// Adds the timestamp resolve to the encoder. Call last, before `finish`.
    pub fn finish_timing(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(t) = &self.timer {
            let n = t.labels.len() as u32 * 2;
            if n > 0 {
                encoder.resolve_query_set(&t.set, 0..n, &t.resolve, 0);
                encoder.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, n as u64 * 8);
            }
        }
    }

    /// GPU milliseconds per labelled pass of the last submitted frame. Waits for the GPU.
    pub fn read_timing(&self) -> Vec<(&'static str, f64)> {
        let Some(t) = &self.timer else { return Vec::new() };
        let n = t.labels.len();
        if n == 0 {
            return Vec::new();
        }
        let slice = t.read.slice(0..n as u64 * 16);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let out = {
            let data = slice.get_mapped_range().expect("mapped range");
            let ticks: &[u64] = bytemuck::cast_slice(&data);
            if std::env::var_os("EDIT_RAW_TICKS").is_some() {
                eprintln!("raw ticks {:?} labels {:?}", ticks, t.labels);
            }
            t.labels
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let d = ticks[i * 2 + 1].saturating_sub(ticks[i * 2]);
                    (*l, d as f64 * t.period_ns as f64 / 1e6)
                })
                .collect()
        };
        t.read.unmap();
        out
    }

    /// The full 100 MP apply, tile by tile, as an export runs it. The base is
    /// brought up to date first.
    pub fn export(&mut self) -> ExportStats {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let key = self.params.base_key();
        if self.base_key != Some(key) {
            self.run_guided(&mut encoder, &self.proxy, None, None);
            self.base_key = Some(key);
        }
        self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");

        let ab = view_of(&self.proxy.textures[2]);
        let tile_view = view_of(&self.tile);
        let group = bind(
            &self.device,
            &self.export_pipeline.get_bind_group_layout(0),
            &[
                (0, self.params_buffer.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&self.source_all)),
                (3, wgpu::BindingResource::TextureView(&ab)),
                (4, wgpu::BindingResource::TextureView(&tile_view)),
            ],
        );
        let started = std::time::Instant::now();
        let mut stats = ExportStats::default();
        let mut gpu_ms = 0.0;
        for ty in 0..HEIGHT.div_ceil(TILE) {
            for tx in 0..WIDTH.div_ceil(TILE) {
                let origin = [(tx * TILE) as f32, (ty * TILE) as f32];
                let gp = self.gpu_params(View::Actual { origin }, (TILE, TILE), true);
                self.queue.write_buffer(&self.params_buffer, 0, bytemuck::bytes_of(&gp));
                if let Some(t) = self.timer.as_mut() {
                    t.labels.clear();
                }
                let ts = self.timer.as_mut().and_then(|t| t.pair("tile"));
                let mut encoder = self.device.create_command_encoder(&Default::default());
                {
                    let tw = match (&self.timer, ts) {
                        (Some(t), Some((b, e))) => Some(wgpu::ComputePassTimestampWrites {
                            query_set: &t.set,
                            beginning_of_pass_write_index: Some(b),
                            end_of_pass_write_index: Some(e),
                        }),
                        _ => None,
                    };
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("tile"), timestamp_writes: tw });
                    pass.set_pipeline(&self.export_pipeline);
                    pass.set_bind_group(0, &group, &[]);
                    let (gx, gy) = groups(TILE, TILE);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                self.finish_timing(&mut encoder);
                self.queue.submit([encoder.finish()]);
                gpu_ms += self.read_timing().iter().map(|t| t.1).sum::<f64>();
                stats.tiles += 1;
            }
        }
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        stats.wall_ms = started.elapsed().as_secs_f64() * 1000.0;
        stats.gpu_ms = gpu_ms;
        stats
    }

    /// Renders a view into an offscreen `Rgba16Float` target and reads it back
    /// as linear RGBA floats.
    pub fn render_offscreen(&mut self, view: View, size: (u32, u32)) -> Vec<[f32; 4]> {
        let format = wgpu::TextureFormat::Rgba16Float;
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.encode_frame(&mut encoder, &view_of(&target), format, size, view);
        self.queue.submit([encoder.finish()]);
        let raw = self.read_texture(&target, size, 8);
        raw.chunks_exact(8)
            .map(|px| {
                let h = |i: usize| f16_to_f32(u16::from_le_bytes([px[i], px[i + 1]]));
                [h(0), h(2), h(4), h(6)]
            })
            .collect()
    }

    /// GPU cost of one view pass, measured as throughput: `n` view passes into
    /// an offscreen Rgba16Float target in one command buffer, wall time / n.
    /// The base is brought up to date first and not counted. (On this Mac the
    /// render pass's end-of-pass timestamp resolves to the previous frame's
    /// value, even from a separate later submission, so per-frame view timing
    /// reads 0; compute-pass timestamps are fine.)
    pub fn view_throughput(&mut self, view: View, size: (u32, u32), n: u32) -> f64 {
        let format = wgpu::TextureFormat::Rgba16Float;
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("throughput"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let target_view = view_of(&target);
        let timer = self.timer.take();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.encode_frame(&mut encoder, &target_view, format, size, view);
        self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let started = std::time::Instant::now();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for _ in 0..n {
            self.encode_frame(&mut encoder, &target_view, format, size, view);
        }
        self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let ms = started.elapsed().as_secs_f64() * 1000.0 / n as f64;
        self.timer = timer;
        ms
    }

    /// GPU cost of a base rebuild, as throughput: `n` rebuilds in one command
    /// buffer, wall / n. With `moments`, each rebuild also recomputes the
    /// full-resolution moments (a white-balance change); without, only the
    /// box filters and coefficients run (a radius or eps change).
    pub fn base_throughput(&mut self, n: u32, moments: bool) -> f64 {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.run_guided(&mut encoder, &self.proxy, None, None);
        self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let started = std::time::Instant::now();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for _ in 0..n {
            if moments {
                self.proxy.moments_wb.set(None);
            }
            self.run_guided(&mut encoder, &self.proxy, None, None);
        }
        self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        self.base_key = None;
        started.elapsed().as_secs_f64() * 1000.0 / n as f64
    }

    /// Compares the proxy base with one computed directly at `level`. Returns,
    /// per pixel of that level: (proxy − reference, proxy, reference, I), stops.
    pub fn compare_base(&mut self, level: u32) -> ((u32, u32), Vec<[f32; 4]>) {
        let set = Self::guided_set(&self.device, &self.guided, &self.source, level, self.full_moments);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let key = self.params.base_key();
        if self.base_key != Some(key) {
            self.run_guided(&mut encoder, &self.proxy, None, None);
            self.base_key = Some(key);
        }
        self.run_guided(&mut encoder, &set, None, None);
        let out = storage_texture(&self.device, "compare", set.size, wgpu::TextureFormat::Rgba32Float);
        let level_view = self.source.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: level,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let gp = self.gpu_params(View::Fit, set.size, false);
        self.queue.write_buffer(&self.params_buffer, 0, bytemuck::bytes_of(&gp));
        let ab = view_of(&self.proxy.textures[2]);
        let ab_ref = view_of(&set.textures[2]);
        let out_view = view_of(&out);
        let group = bind(
            &self.device,
            &self.quality_pipeline.get_bind_group_layout(0),
            &[
                (0, self.params_buffer.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&level_view)),
                (3, wgpu::BindingResource::TextureView(&ab)),
                (5, wgpu::BindingResource::TextureView(&ab_ref)),
                (4, wgpu::BindingResource::TextureView(&out_view)),
            ],
        );
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.quality_pipeline);
            pass.set_bind_group(0, &group, &[]);
            let (gx, gy) = groups(set.size.0, set.size.1);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        self.queue.submit([encoder.finish()]);
        let raw = self.read_texture(&out, set.size, 16);
        let values = bytemuck::cast_slice::<u8, [f32; 4]>(&raw).to_vec();
        (set.size, values)
    }

    fn read_texture(&self, texture: &wgpu::Texture, (w, h): (u32, u32), bpp: u32) -> Vec<u8> {
        let row = w * bpp;
        let padded = row.div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: padded as u64 * h as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let data = slice.get_mapped_range().expect("mapped range");
        let mut out = Vec::with_capacity((row * h) as usize);
        for y in 0..h as usize {
            let start = y * padded as usize;
            out.extend_from_slice(&data[start..start + row as usize]);
        }
        out
    }
}

pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) as u32) << 31;
    let exp = ((h >> 10) & 0x1f) as u32;
    let mant = (h & 0x3ff) as u32;
    let bits = match (exp, mant) {
        (0, 0) => sign,
        (0, m) => {
            // Subnormal: normalise.
            let mut e = 127 - 15 + 1;
            let mut m = m;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x3ff) << 13)
        }
        (0x1f, 0) => sign | 0x7f80_0000,
        (0x1f, m) => sign | 0x7f80_0000 | (m << 13),
        (e, m) => sign | ((e + 127 - 15) << 23) | (m << 13),
    };
    f32::from_bits(bits)
}

#[cfg(test)]
mod tests {
    use super::f16_to_f32;

    #[test]
    fn halves() {
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x4c00), 16.0);
        assert!((f16_to_f32(0x0001) - 5.960_464_5e-8).abs() < 1e-12);
    }
}
