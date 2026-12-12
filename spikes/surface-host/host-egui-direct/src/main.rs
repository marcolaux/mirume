//! Spike: one window, one swapchain, one device, egui as the widget layer.
//!
//! Unlike `host-gpui`, `host-slint` and `host-egui`, nothing here relies on
//! macOS stacking two layers. The app owns the winit window, the wgpu device
//! and an `Rgba16Float` / extended-linear swapchain. Each frame:
//!
//! 1. the photo stand-in (the probe engine's shader) is drawn into the centre
//!    area of the swapchain image;
//! 2. egui's chrome, cached in an 8-bit offscreen texture, is composited over
//!    it (sRGB-encoded premultiplied → linear, in one full-screen pass).
//!
//! egui only runs, tessellates and re-renders that texture when the chrome
//! changes (animation, input, or a repaint egui asks for). A still chrome over
//! a moving photo costs one composite pass per frame.
//!
//! Everything runs on the main thread, so main-thread CPU here includes the
//! photo and the composite, unlike in the other hosts.
//!
//! Shared flags: `--seconds`, `--warmup`, `--screen`, `--still-chrome`,
//! `--no-surface`, `--sdr-surface`, `--heavy-chrome`.

use std::sync::Arc;
use std::time::Instant;

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};
use egui_wgpu::wgpu;
use objc2::MainThreadMarker;
use objc2_app_kit::NSView;
use probe_engine::bench::{BenchArgs, BenchRun, report};
use probe_engine::mac::{self, ScreenChoice};
use probe_engine::{FrameStats, SurfaceInfo};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

const TOOLBAR_HEIGHT: f32 = 44.0;
const SIDEBAR_WIDTH: f32 = 220.0;
const INSPECTOR_WIDTH: f32 = 300.0;
const STATUS_HEIGHT: f32 = 26.0;
const PANEL_WIDTH: f32 = 340.0;
const PANEL_HEIGHT: f32 = 76.0;
const PHOTO_WIDTH: u32 = 8192;
const PHOTO_HEIGHT: u32 = 5464;

const COMPOSE_WGSL: &str = r#"
@group(0) @binding(0) var chrome: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

fn linear_from_gamma(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// The chrome texture holds egui's sRGB-encoded, premultiplied output.
@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(chrome, vec2<i32>(pos.xy), 0);
    if (c.a <= 0.0) {
        discard;
    }
    let lin = linear_from_gamma(c.rgb / c.a) * c.a;
    return vec4<f32>(lin, c.a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PhotoUniforms {
    view: [f32; 4],
    surface: [f32; 4],
}

fn choice(args: &BenchArgs) -> ScreenChoice {
    match args.screen.as_str() {
        "sdr" => ScreenChoice::Sdr,
        "keep" => ScreenChoice::Keep,
        _ => ScreenChoice::Hdr,
    }
}

fn pct(sorted: &[f32], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize] as f64
}

// ---- chrome (same content as host-egui) --------------------------------------

struct Chrome {
    animate: bool,
    heavy: bool,
    no_surface: bool,
    epoch: Instant,
    status: String,
    clicks: u32,
    frames: u64,
}

impl Chrome {
    /// Builds the chrome and returns the centre area in points.
    fn ui(&mut self, ui: &mut egui::Ui) -> Rect {
        self.frames += 1;
        let t = if self.animate { self.epoch.elapsed().as_secs_f32() } else { 0.6 };
        let bg = Color32::from_rgb(0x23, 0x24, 0x28);
        let text = Color32::from_rgb(0xe6, 0xe7, 0xea);
        let dim = Color32::from_rgb(0x8b, 0x8d, 0x94);

        egui::Panel::top("toolbar")
            .exact_size(TOOLBAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(Color32::from_rgb(0x2b, 0x2d, 0x31)).inner_margin(egui::Margin::symmetric(16, 0)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(egui::RichText::new("host-egui-direct — one swapchain, egui composited").color(text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        for label in ["HDR", "1:1", "Fit"] {
                            let _ = ui.button(label);
                        }
                    });
                });
            });
        egui::Panel::left("sidebar")
            .exact_size(SIDEBAR_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(bg).inner_margin(12))
            .show(ui, |ui| {
                ui.label(egui::RichText::new("LIBRARY").small().color(dim));
                for (i, label) in
                    ["All photographs", "2026-12 Winter light", "2026-11 Harbour", "Rated 4+ and up", "Bin"].iter().enumerate()
                {
                    let _ = ui.selectable_label(i == 0, egui::RichText::new(*label).color(text));
                }
            });
        if self.heavy {
            egui::Panel::right("inspector")
                .exact_size(INSPECTOR_WIDTH)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(bg).inner_margin(12))
                .show(ui, |ui| inspector(ui, t, text, dim));
        }
        egui::CentralPanel::no_frame()
            .show(ui, |ui| {
                let centre = ui.max_rect();
                if self.no_surface {
                    ui.painter().rect_filled(centre, 0.0, Color32::from_rgb(0x10, 0x11, 0x14));
                }
                let travel = (centre.width() - PANEL_WIDTH - 48.0).max(0.0);
                let panel_x = centre.min.x + 24.0 + travel * (0.5 + 0.5 * (t * 1.1).sin());
                let panel_y = centre.min.y + 40.0 + 30.0 * (0.5 + 0.5 * (t * 1.7).cos());
                let panel_rect = Rect::from_min_size(Pos2::new(panel_x, panel_y), Vec2::new(PANEL_WIDTH, PANEL_HEIGHT));
                if ui.interact(panel_rect, ui.scope_id().with("panel"), egui::Sense::click()).clicked() {
                    self.clicks += 1;
                }
                let painter = ui.painter();
                painter.rect(
                    panel_rect,
                    CornerRadius::same(12),
                    Color32::from_rgba_unmultiplied(0x1f, 0x29, 0x33, 0xb0),
                    Stroke::new(1.0, Color32::from_white_alpha(0x40)),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    panel_rect.min + Vec2::new(16.0, 22.0),
                    egui::Align2::LEFT_CENTER,
                    "egui panel over the photo, same swapchain",
                    egui::FontId::proportional(14.0),
                    text,
                );
                painter.text(
                    panel_rect.min + Vec2::new(16.0, 48.0),
                    egui::Align2::LEFT_CENTER,
                    format!("partly transparent · egui frame {} · clicked {}", self.frames, self.clicks),
                    egui::FontId::proportional(11.0),
                    Color32::from_white_alpha(0xb0),
                );
                let strip = Rect::from_min_max(Pos2::new(centre.min.x, centre.max.y - STATUS_HEIGHT), centre.max);
                painter.rect_filled(strip, 0.0, Color32::from_black_alpha(0xa0));
                painter.text(
                    strip.left_center() + Vec2::new(12.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    &self.status,
                    egui::FontId::proportional(11.0),
                    text,
                );
                painter.text(
                    strip.right_center() - Vec2::new(12.0, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    format!("t = {t:6.2} s"),
                    egui::FontId::proportional(11.0),
                    text,
                );
                centre
            })
            .inner
    }
}

fn inspector(ui: &mut egui::Ui, t: f32, text: Color32, dim: Color32) {
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.label(egui::RichText::new("HISTOGRAM").small().color(dim));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 90.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, Color32::from_rgb(0x18, 0x19, 0x1c));
    let bar_w = rect.width() / 256.0;
    for i in 0..256 {
        let v = 0.5 + 0.35 * (t * 2.0 + i as f32 * 0.07).sin() + 0.15 * (t * 3.3 + i as f32 * 0.21).cos();
        let h = v.clamp(0.02, 1.0) * rect.height();
        let x = rect.min.x + i as f32 * bar_w;
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(x, rect.max.y - h), Pos2::new(x + bar_w.max(1.0), rect.max.y)),
            0.0,
            Color32::from_rgb(0x9a, 0xa4, 0xb5),
        );
    }
    ui.add_space(8.0);
    ui.label(egui::RichText::new("ADJUSTMENTS").small().color(dim));
    for i in 0..16 {
        let v = (t * 0.7 + i as f32 * 0.4).sin();
        ui.horizontal(|ui| {
            ui.add_sized([86.0, 16.0], egui::Label::new(egui::RichText::new(format!("Slider {i:02}")).color(text)));
            let (track, _) = ui.allocate_exact_size(Vec2::new(140.0, 6.0), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(track, 3.0, Color32::from_rgb(0x3a, 0x3d, 0x43));
            let fill = Rect::from_min_size(track.min, Vec2::new(track.width() * (0.5 + 0.5 * v), track.height()));
            p.rect_filled(fill, 3.0, Color32::from_rgb(0x3b, 0x5b, 0xdb));
            ui.label(egui::RichText::new(format!("{v:+.2}")).color(text));
        });
    }
    ui.add_space(8.0);
    ui.label(egui::RichText::new("METADATA").small().color(dim));
    for i in 0..20 {
        ui.horizontal(|ui| {
            ui.add_sized([110.0, 14.0], egui::Label::new(egui::RichText::new(format!("Field {i:02}")).small().color(dim)));
            let value = if i < 4 { format!("{:.3}", t * (i + 1) as f32) } else { format!("Value {i:02}") };
            ui.label(egui::RichText::new(value).small().color(text));
        });
    }
}

// ---- GPU ---------------------------------------------------------------------

struct Gpu {
    adapter_name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    extended: bool,
    photo_pipeline: wgpu::RenderPipeline,
    photo_bind: wgpu::BindGroup,
    photo_uniforms: wgpu::Buffer,
    compose_pipeline: wgpu::RenderPipeline,
    compose_layout: wgpu::BindGroupLayout,
    chrome_tex: wgpu::Texture,
    chrome_bind: wgpu::BindGroup,
    egui_renderer: egui_wgpu::Renderer,
}

impl Gpu {
    fn new(window: Arc<Window>, hdr: bool) -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window.clone()).expect("surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .expect("adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("host-egui-direct"),
            required_limits: wgpu::Limits { max_texture_dimension_2d: PHOTO_WIDTH, ..wgpu::Limits::default() },
            ..Default::default()
        }))
        .expect("device");
        let caps = surface.get_capabilities(&adapter);
        let size = window.inner_size();
        let mut config = surface.get_default_config(&adapter, size.width.max(1), size.height.max(1)).expect("config");
        let float = caps.format_capabilities.iter().any(|c| {
            c.format == wgpu::TextureFormat::Rgba16Float && c.color_spaces.contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
        });
        let extended = hdr && float;
        if extended {
            config.format = wgpu::TextureFormat::Rgba16Float;
            config.color_space = wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
        } else if let Some(srgb) = caps.formats.iter().find(|f| f.remove_srgb_suffix() != **f) {
            config.format = *srgb;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&device, &config);

        // Photo stand-in: the probe engine's shader and 44.8 MP float texture.
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("photo"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../probe-engine/src/shader.wgsl").into()),
        });
        let photo = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("photo"),
            size: wgpu::Extent3d { width: PHOTO_WIDTH, height: PHOTO_HEIGHT, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let photo_view = photo.create_view(&Default::default());
        let make = |entry: &str, target: wgpu::TextureFormat| {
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
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let generate = make("fs_generate", wgpu::TextureFormat::Rgba16Float);
        {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("generate"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &photo_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&generate);
                pass.draw(0..3, 0..1);
            }
            queue.submit([enc.finish()]);
        }
        let photo_pipeline = make("fs_view", config.format);
        let photo_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("photo uniforms"),
            size: std::mem::size_of::<PhotoUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::MirrorRepeat,
            address_mode_v: wgpu::AddressMode::MirrorRepeat,
            ..Default::default()
        });
        let photo_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("photo"),
            layout: &photo_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: photo_uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&photo_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });

        // Composite: chrome texture over the swapchain image, premultiplied.
        let compose_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compose"),
            source: wgpu::ShaderSource::Wgsl(COMPOSE_WGSL.into()),
        });
        let compose_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compose"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let compose_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compose"),
            bind_group_layouts: &[Some(&compose_layout)],
            immediate_size: 0,
        });
        let compose_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("compose"),
            layout: Some(&compose_pl),
            vertex: wgpu::VertexState {
                module: &compose_shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &compose_shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let (chrome_tex, chrome_bind) = Self::chrome_target(&device, &compose_layout, config.width, config.height);
        let egui_renderer = egui_wgpu::Renderer::new(&device, wgpu::TextureFormat::Rgba8Unorm, Default::default());
        Gpu {
            adapter_name: adapter.get_info().name,
            device,
            queue,
            surface,
            config,
            extended,
            photo_pipeline,
            photo_bind,
            photo_uniforms,
            compose_pipeline,
            compose_layout,
            chrome_tex,
            chrome_bind,
            egui_renderer,
        }
    }

    fn chrome_target(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        w: u32,
        h: u32,
    ) -> (wgpu::Texture, wgpu::BindGroup) {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("chrome"),
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("chrome"),
            layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
        });
        (tex, bind)
    }

    fn resize(&mut self, w: u32, h: u32) {
        self.config.width = w.max(1);
        self.config.height = h.max(1);
        self.surface.configure(&self.device, &self.config);
        let (tex, bind) = Self::chrome_target(&self.device, &self.compose_layout, self.config.width, self.config.height);
        self.chrome_tex = tex;
        self.chrome_bind = bind;
    }
}

// ---- app ---------------------------------------------------------------------

#[derive(Default)]
struct Samples {
    intervals: Vec<f32>,
    cpu: Vec<f32>,
    acquire: Vec<f32>,
    chrome_cpu: Vec<f32>,
    chrome_frames: u64,
    last_present: Option<Instant>,
    started: Option<Instant>,
}

struct App {
    args: BenchArgs,
    run: BenchRun,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    chrome: Chrome,
    chrome_dirty: bool,
    next_chrome: Option<Instant>,
    centre_pt: Rect,
    last_tick: Instant,
    epoch: Instant,
    samples: Samples,
    done: bool,
}

impl App {
    fn frame(&mut self, _event_loop: &ActiveEventLoop) {
        let (Some(window), Some(gpu), Some(state)) = (self.window.clone(), self.gpu.as_mut(), self.egui_state.as_mut())
        else {
            return;
        };
        let frame_start = Instant::now();
        let recording = self.run.is_recording();
        let ppp = window.scale_factor() as f32;

        // 1. Chrome: only when something changed.
        let due = self.next_chrome.is_some_and(|t| Instant::now() >= t);
        let chrome_cmd = if self.chrome_dirty || self.args.animate_chrome || due {
            self.chrome_dirty = false;
            self.next_chrome = None;
            let c0 = Instant::now();
            let input = state.take_egui_input(&window);
            let chrome = &mut self.chrome;
            let mut centre = self.centre_pt;
            let out = self.egui_ctx.run_ui(input, |ui| centre = chrome.ui(ui));
            self.centre_pt = centre;
            state.handle_platform_output(&window, out.platform_output);
            if let Some(vp) = out.viewport_output.get(&egui::ViewportId::ROOT) {
                if vp.repaint_delay.is_zero() {
                    self.chrome_dirty = true;
                } else if vp.repaint_delay < std::time::Duration::from_secs(3600) {
                    self.next_chrome = Some(Instant::now() + vp.repaint_delay);
                }
            }
            let jobs = self.egui_ctx.tessellate(out.shapes, out.pixels_per_point);
            let screen = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [gpu.config.width, gpu.config.height],
                pixels_per_point: out.pixels_per_point,
            };
            for (id, deltas) in &out.textures_delta.set {
                for delta in deltas {
                    gpu.egui_renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
                }
            }
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            let extra = gpu.egui_renderer.update_buffers(&gpu.device, &gpu.queue, &mut enc, &jobs, &screen);
            {
                let view = gpu.chrome_tex.create_view(&Default::default());
                let mut pass = enc
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("egui chrome"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                gpu.egui_renderer.render(&mut pass, &jobs, &screen);
            }
            for id in &out.textures_delta.free {
                gpu.egui_renderer.free_texture(id);
            }
            if recording {
                self.samples.chrome_frames += 1;
                self.samples.chrome_cpu.push(c0.elapsed().as_secs_f32() * 1000.0);
            }
            Some(extra.into_iter().chain(std::iter::once(enc.finish())).collect::<Vec<_>>())
        } else {
            None
        };

        // 2. Photo + composite into the swapchain image.
        let a0 = Instant::now();
        let surface_tex = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                gpu.surface.configure(&gpu.device, &gpu.config);
                return;
            }
            _ => return,
        };
        let acquire_ms = a0.elapsed().as_secs_f32() * 1000.0;
        let view = surface_tex.texture.create_view(&Default::default());
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.012, g: 0.012, b: 0.014, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if !self.args.no_surface {
                let c = self.centre_pt;
                let (x, y) = ((c.min.x * ppp).max(0.0), (c.min.y * ppp).max(0.0));
                let w = (c.width() * ppp).min(gpu.config.width as f32 - x).max(1.0);
                let h = (c.height() * ppp).min(gpu.config.height as f32 - y).max(1.0);
                let t = self.epoch.elapsed().as_secs_f32();
                let zoom = 1.0 + 1.5 * (0.5 + 0.5 * (t * 0.7).sin());
                let uniforms = PhotoUniforms {
                    view: [0.08 * (t * 0.9).sin(), 0.06 * (t * 0.6).cos(), zoom, t],
                    surface: [w / h, if gpu.extended { 1.0 } else { 0.0 }, 0.0, 0.0],
                };
                gpu.queue.write_buffer(&gpu.photo_uniforms, 0, bytemuck::bytes_of(&uniforms));
                pass.set_viewport(x, y, w, h, 0.0, 1.0);
                pass.set_pipeline(&gpu.photo_pipeline);
                pass.set_bind_group(0, &gpu.photo_bind, &[]);
                pass.draw(0..3, 0..1);
                pass.set_viewport(0.0, 0.0, gpu.config.width as f32, gpu.config.height as f32, 0.0, 1.0);
            }
            pass.set_pipeline(&gpu.compose_pipeline);
            pass.set_bind_group(0, &gpu.chrome_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        let mut buffers = chrome_cmd.unwrap_or_default();
        buffers.push(enc.finish());
        gpu.queue.submit(buffers);
        window.pre_present_notify();
        gpu.queue.present(surface_tex);
        let now = Instant::now();
        if recording {
            if self.samples.started.is_none() {
                self.samples.started = Some(now);
            } else if let Some(last) = self.samples.last_present {
                self.samples.intervals.push((now - last).as_secs_f32() * 1000.0);
            }
            self.samples.cpu.push((now - frame_start).as_secs_f32() * 1000.0 - acquire_ms);
            self.samples.acquire.push(acquire_ms);
        }
        self.samples.last_present = Some(now);
    }

    /// Bench clock, four times a second.
    fn tick(&mut self, event_loop: &ActiveEventLoop) {
        if self.last_tick.elapsed().as_millis() >= 250 {
            self.last_tick = Instant::now();
            let was = self.run.is_recording();
            let finished = self.run.tick(None, f64::NAN, f64::NAN);
            if self.run.is_recording() && !was {
                self.samples = Samples::default();
            }
            if finished && !self.done {
                self.done = true;
                self.report();
                event_loop.exit();
            }
        }
    }

    fn report(&mut self) {
        let (Some(window), Some(gpu)) = (&self.window, &self.gpu) else { return };
        let ns_window = ns_window_of(window);
        let screen = mac::screen_of(&ns_window).expect("on a screen");
        self.run.headroom.current.push(screen.edr_current);
        self.run.headroom.potential = screen.edr_potential;
        let s = &mut self.samples;
        let seconds = s.started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        for v in [&mut s.intervals, &mut s.cpu, &mut s.acquire, &mut s.chrome_cpu] {
            v.sort_by(|a, b| a.total_cmp(b));
        }
        let median = pct(&s.intervals, 0.5);
        let stats = FrameStats {
            frames: s.intervals.len() + 1,
            seconds,
            interval_ms_p50: median,
            interval_ms_p95: pct(&s.intervals, 0.95),
            interval_ms_p99: pct(&s.intervals, 0.99),
            interval_ms_max: s.intervals.last().copied().unwrap_or(0.0) as f64,
            late_frames: s.intervals.iter().filter(|v| (**v as f64) > median * 1.5).count(),
            cpu_ms_p50: pct(&s.cpu, 0.5),
            cpu_ms_p99: pct(&s.cpu, 0.99),
            acquire_ms_p50: pct(&s.acquire, 0.5),
            acquire_ms_p99: pct(&s.acquire, 0.99),
        };
        let info = SurfaceInfo {
            adapter: gpu.adapter_name.clone(),
            backend: "Metal".into(),
            format: probe_engine::wgpu::TextureFormat::Rgba16Float,
            color_space: if gpu.extended {
                probe_engine::wgpu::SurfaceColorSpace::ExtendedSrgbLinear
            } else {
                probe_engine::wgpu::SurfaceColorSpace::Auto
            },
            extended_range: gpu.extended,
            present_mode: probe_engine::wgpu::PresentMode::Fifo,
        };
        let chrome_fps = if seconds > 0.0 { s.chrome_frames as f64 / seconds } else { 0.0 };
        let ppp = window.scale_factor();
        let c = self.centre_pt;
        println!(
            "{}",
            report(
                "egui-direct",
                &self.run.args,
                &screen.name,
                screen.max_fps,
                screen.scale,
                ((c.width() as f64 * ppp) as u32, (c.height() as f64 * ppp) as u32),
                if self.args.no_surface { None } else { Some(&info) },
                if self.args.no_surface { None } else { Some(&stats) },
                &self.run.headroom,
                &[
                    ("window_number", mac::window_number(&ns_window).to_string()),
                    ("chrome_fps", format!("{chrome_fps:.3}")),
                    ("chrome_frames", s.chrome_frames.to_string()),
                    (
                        "chrome_cpu_ms",
                        format!(
                            "{{\"p50\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
                            pct(&s.chrome_cpu, 0.5),
                            pct(&s.chrome_cpu, 0.99),
                            s.chrome_cpu.last().copied().unwrap_or(0.0)
                        ),
                    ),
                    ("present_fps", format!("{:.3}", if seconds > 0.0 { stats.frames as f64 / seconds } else { 0.0 })),
                    ("note", "\"main thread also draws the photo and the composite\"".into()),
                ],
            )
        );
    }
}

fn ns_window_of(window: &Window) -> objc2::rc::Retained<objc2_app_kit::NSWindow> {
    let RawWindowHandle::AppKit(h) = window.window_handle().expect("handle").as_raw() else { panic!("not AppKit") };
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    view.window().expect("window")
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title("host-egui-direct")
                        .with_inner_size(winit::dpi::LogicalSize::new(1400.0, 900.0)),
                )
                .expect("window"),
        );
        let mtm = MainThreadMarker::new().expect("main thread");
        let ns_window = ns_window_of(&window);
        mac::place_window(mtm, &ns_window, choice(&self.args), 1400.0, 900.0);
        eprintln!("window_number {}", mac::window_number(&ns_window));
        let gpu = Gpu::new(window.clone(), self.args.hdr);
        self.chrome.status = format!(
            "{} · {:?} · {}",
            gpu.adapter_name,
            gpu.config.format,
            if gpu.extended { "ExtendedSrgbLinear · extended range" } else { "SDR" }
        );
        let state = egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        self.egui_state = Some(state);
        self.gpu = Some(gpu);
        self.window = Some(window);
        self.chrome_dirty = true;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        // egui-winit asks for a repaint on every RedrawRequested; that is our
        // own frame request, not a change to the chrome, so it is not passed on.
        if let (Some(window), Some(state)) = (&self.window, self.egui_state.as_mut())
            && !matches!(event, WindowEvent::RedrawRequested)
        {
            let resp = state.on_window_event(window, &event);
            if resp.repaint {
                self.chrome_dirty = true;
            }
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gpu) = self.gpu.as_mut() {
                    gpu.resize(size.width, size.height);
                }
                self.chrome_dirty = true;
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Draw only when something moves: the photo, or the chrome.
        let due = self.next_chrome.is_some_and(|t| Instant::now() >= t);
        let needs = !self.args.no_surface || self.args.animate_chrome || self.chrome_dirty || due;
        if needs {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::Poll);
        } else {
            let mut wake = Instant::now() + std::time::Duration::from_millis(250);
            if let Some(t) = self.next_chrome {
                wake = wake.min(t);
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
        }
        self.tick(event_loop);
    }
}

fn main() {
    let args = BenchArgs::parse();
    let event_loop = EventLoop::new().expect("event loop");
    event_loop.set_control_flow(ControlFlow::Poll);
    let epoch = Instant::now();
    let mut app = App {
        run: BenchRun::new(args.clone()),
        chrome: Chrome {
            animate: args.animate_chrome,
            heavy: args.heavy_chrome,
            no_surface: args.no_surface,
            epoch,
            status: "starting…".into(),
            clicks: 0,
            frames: 0,
        },
        args,
        window: None,
        gpu: None,
        egui_ctx: egui::Context::default(),
        egui_state: None,
        chrome_dirty: true,
        next_chrome: None,
        centre_pt: Rect::from_min_size(Pos2::new(SIDEBAR_WIDTH, TOOLBAR_HEIGHT), Vec2::new(1180.0, 856.0)),
        last_tick: Instant::now(),
        epoch,
        samples: Samples::default(),
        done: false,
    };
    event_loop.run_app(&mut app).expect("run");
}
