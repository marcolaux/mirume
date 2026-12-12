//! Spike: a UI-independent render engine that draws into a surface it is handed.
//!
//! It knows nothing about the toolkit hosting it. The host creates a native
//! layer, passes the pointer in, and tells the engine when the size changes.
//! The engine owns its wgpu device and presents from its own thread, so the
//! toolkit's main thread cannot hold a frame back.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub mod bench;
#[cfg(target_os = "macos")]
pub mod mac;

pub use wgpu;

const PHOTO_WIDTH: u32 = 8192;
const PHOTO_HEIGHT: u32 = 5464; // 44.8 megapixels

/// What the host asks for.
#[derive(Clone, Copy, Debug)]
pub struct ProbeOptions {
    /// Ask for a float surface in an extended-range colour space.
    pub hdr: bool,
}

/// What the engine got.
#[derive(Clone, Debug)]
pub struct SurfaceInfo {
    pub adapter: String,
    pub backend: String,
    pub format: wgpu::TextureFormat,
    pub color_space: wgpu::SurfaceColorSpace,
    pub extended_range: bool,
    pub present_mode: wgpu::PresentMode,
}

#[derive(Clone, Debug, Default)]
pub struct FrameStats {
    pub frames: usize,
    pub seconds: f64,
    pub interval_ms_p50: f64,
    pub interval_ms_p95: f64,
    pub interval_ms_p99: f64,
    pub interval_ms_max: f64,
    /// Frames whose interval exceeded 1.5 times the median.
    pub late_frames: usize,
    /// Time from acquiring the drawable to returning from present.
    pub cpu_ms_p50: f64,
    pub cpu_ms_p99: f64,
    /// Time blocked waiting for the next drawable.
    pub acquire_ms_p50: f64,
    pub acquire_ms_p99: f64,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view: [f32; 4],
    surface: [f32; 4],
}

struct Samples {
    intervals: Vec<f32>,
    cpu: Vec<f32>,
    acquire: Vec<f32>,
    started: Option<Instant>,
    last_present: Option<Instant>,
}

struct Shared {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: Mutex<wgpu::SurfaceConfiguration>,
    // Packed (width << 32 | height) the host wants; 0 means unchanged.
    pending_size: AtomicU64,
    running: AtomicBool,
    recording: AtomicBool,
    info: SurfaceInfo,
    samples: Mutex<Samples>,
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform_buffer: wgpu::Buffer,
}

pub struct Probe {
    shared: Arc<Shared>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

#[derive(Debug)]
pub struct ProbeError(pub String);

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ProbeError {}

impl Probe {
    /// Creates the engine on a `CAMetalLayer`.
    ///
    /// # Safety
    /// `layer` must point to a live `CAMetalLayer` that outlives the probe.
    #[cfg(target_os = "macos")]
    pub unsafe fn new_on_metal_layer(
        layer: *mut core::ffi::c_void,
        width: u32,
        height: u32,
        options: ProbeOptions,
    ) -> Result<Self, ProbeError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer))
        }
        .map_err(|e| ProbeError(format!("create surface: {e}")))?;
        Self::finish(instance, surface, width, height, options)
    }

    fn finish(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        options: ProbeOptions,
    ) -> Result<Self, ProbeError> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| ProbeError(format!("request adapter: {e}")))?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("probe-engine"),
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: PHOTO_WIDTH,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }))
        .map_err(|e| ProbeError(format!("request device: {e}")))?;

        let caps = surface.get_capabilities(&adapter);
        let mut format = caps.formats[0];
        let mut color_space = wgpu::SurfaceColorSpace::Auto;
        let mut extended_range = false;
        if options.hdr {
            let float = caps.format_capabilities.iter().find(|c| {
                c.format == wgpu::TextureFormat::Rgba16Float
                    && c.color_spaces
                        .contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
            });
            if float.is_some() {
                format = wgpu::TextureFormat::Rgba16Float;
                color_space = wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
                extended_range = true;
            }
        }
        if !extended_range {
            // Linear values go out through an sRGB-encoding format.
            if let Some(srgb) = caps.formats.iter().find(|f| f.remove_srgb_suffix() != **f) {
                format = *srgb;
            }
        }

        let mut config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .ok_or_else(|| ProbeError("surface is not supported by the adapter".into()))?;
        config.format = format;
        config.color_space = color_space;
        config.present_mode = wgpu::PresentMode::Fifo;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&device, &config);

        let adapter_info = adapter.get_info();
        let info = SurfaceInfo {
            adapter: adapter_info.name.clone(),
            backend: format!("{:?}", adapter_info.backend),
            format,
            color_space,
            extended_range,
            present_mode: config.present_mode,
        };

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("probe shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        // The "photo": 44.8 MP, 16-bit float, filled once on the GPU.
        let photo = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("photo"),
            size: wgpu::Extent3d {
                width: PHOTO_WIDTH,
                height: PHOTO_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let photo_view = photo.create_view(&wgpu::TextureViewDescriptor::default());

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("photo sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::MirrorRepeat,
            address_mode_v: wgpu::AddressMode::MirrorRepeat,
            ..Default::default()
        });

        let make_pipeline = |entry: &str, target: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fullscreen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(target.into())],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let generate = make_pipeline("fs_generate", wgpu::TextureFormat::Rgba16Float);
        {
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("generate photo"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &photo_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&generate);
                pass.draw(0..3, 0..1);
            }
            queue.submit([encoder.finish()]);
        }

        let pipeline = make_pipeline("fs_view", format);
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view bind group"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&photo_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let shared = Arc::new(Shared {
            adapter,
            device,
            queue,
            surface,
            config: Mutex::new(config),
            pending_size: AtomicU64::new(0),
            running: AtomicBool::new(false),
            recording: AtomicBool::new(false),
            info,
            samples: Mutex::new(Samples {
                intervals: Vec::with_capacity(8192),
                cpu: Vec::with_capacity(8192),
                acquire: Vec::with_capacity(8192),
                started: None,
                last_present: None,
            }),
            pipeline,
            bind_group,
            uniform_buffer,
        });
        Ok(Self {
            shared,
            thread: Mutex::new(None),
        })
    }

    pub fn info(&self) -> &SurfaceInfo {
        &self.shared.info
    }

    /// The display's HDR state. On macOS this must run on the main thread.
    pub fn display_hdr_info(&self) -> wgpu::DisplayHdrInfo {
        self.shared.surface.display_hdr_info(&self.shared.adapter)
    }

    /// Tells the engine the surface's new size in physical pixels.
    pub fn resize(&self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.shared
            .pending_size
            .store(((width as u64) << 32) | height as u64, Ordering::Release);
    }

    /// Starts presenting from the engine's own thread.
    pub fn start(&self) {
        if self.shared.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let shared = self.shared.clone();
        let handle = std::thread::Builder::new()
            .name("probe-render".into())
            .spawn(move || render_loop(shared))
            .expect("spawn render thread");
        *self.thread.lock().unwrap() = Some(handle);
    }

    /// Starts (or restarts) recording frame times, discarding earlier samples.
    pub fn begin_recording(&self) {
        let mut samples = self.shared.samples.lock().unwrap();
        samples.intervals.clear();
        samples.cpu.clear();
        samples.acquire.clear();
        samples.started = Some(Instant::now());
        samples.last_present = None;
        self.shared.recording.store(true, Ordering::Release);
    }

    pub fn stats(&self) -> FrameStats {
        let samples = self.shared.samples.lock().unwrap();
        let mut intervals = samples.intervals.clone();
        let mut cpu = samples.cpu.clone();
        let mut acquire = samples.acquire.clone();
        let seconds = samples
            .started
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        drop(samples);
        let sort = |v: &mut Vec<f32>| v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        sort(&mut intervals);
        sort(&mut cpu);
        sort(&mut acquire);
        let pct = |v: &[f32], p: f64| -> f64 {
            if v.is_empty() {
                return 0.0;
            }
            let i = ((v.len() - 1) as f64 * p).round() as usize;
            v[i] as f64
        };
        let median = pct(&intervals, 0.5);
        FrameStats {
            frames: intervals.len(),
            seconds,
            interval_ms_p50: median,
            interval_ms_p95: pct(&intervals, 0.95),
            interval_ms_p99: pct(&intervals, 0.99),
            interval_ms_max: intervals.last().copied().unwrap_or(0.0) as f64,
            late_frames: intervals
                .iter()
                .filter(|v| (**v as f64) > median * 1.5)
                .count(),
            cpu_ms_p50: pct(&cpu, 0.5),
            cpu_ms_p99: pct(&cpu, 0.99),
            acquire_ms_p50: pct(&acquire, 0.5),
            acquire_ms_p99: pct(&acquire, 0.99),
        }
    }

    pub fn stop(&self) {
        self.shared.running.store(false, Ordering::Release);
        if let Some(handle) = self.thread.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.stop();
    }
}

fn render_loop(shared: Arc<Shared>) {
    let epoch = Instant::now();
    while shared.running.load(Ordering::Acquire) {
        let pending = shared.pending_size.swap(0, Ordering::AcqRel);
        if pending != 0 {
            let mut config = shared.config.lock().unwrap();
            config.width = (pending >> 32) as u32;
            config.height = pending as u32;
            shared.surface.configure(&shared.device, &config);
        }

        let before_acquire = Instant::now();
        let frame = match shared.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            _ => {
                let config = shared.config.lock().unwrap();
                shared.surface.configure(&shared.device, &config);
                continue;
            }
        };
        let acquired = Instant::now();

        let (width, height) = {
            let config = shared.config.lock().unwrap();
            (config.width as f32, config.height as f32)
        };
        let t = epoch.elapsed().as_secs_f32();
        // Slow pan with a breathing zoom between fit and 1:1-ish.
        let zoom = 1.0 + 1.5 * (0.5 + 0.5 * (t * 0.7).sin());
        let uniforms = Uniforms {
            view: [0.08 * (t * 0.9).sin(), 0.06 * (t * 0.6).cos(), zoom, t],
            surface: [
                width / height.max(1.0),
                if shared.info.extended_range { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
        };
        shared
            .queue
            .write_buffer(&shared.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = shared.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("view"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&shared.pipeline);
            pass.set_bind_group(0, &shared.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        shared.queue.submit([encoder.finish()]);
        shared.queue.present(frame);
        let presented = Instant::now();

        if shared.recording.load(Ordering::Acquire) {
            let mut samples = shared.samples.lock().unwrap();
            if let Some(last) = samples.last_present {
                samples
                    .intervals
                    .push((presented - last).as_secs_f32() * 1000.0);
                samples
                    .cpu
                    .push((presented - acquired).as_secs_f32() * 1000.0);
                samples
                    .acquire
                    .push((acquired - before_acquire).as_secs_f32() * 1000.0);
            }
            samples.last_present = Some(presented);
        }
    }
}
