//! Shared Liquid Glass primitive & configuration contract between `mirume-ui`,
//! `mirume-app`, and `mirume-gpu`'s 120 Hz WGSL `LiquidGlassPass` + 3-mip
//! Dual-Kawase blur pyramid.
//!
//! Color-grading guardrail:
//! - Only floating capsules/cards over the edge-to-edge canvas and the
//!   behind-window Sidebar chrome use frosted glass / translucency.
//! - The photo/video canvas surround (`ViewerBackground`) and the Develop/Edit
//!   Inspector remain strictly `alpha = 1.0` neutral opaque surfaces so desktop
//!   wallpaper hues never bias color judgement.

use std::time::{Duration, Instant};

/// Default grace period before releasing offscreen `LiquidGlassPass` pyramid
/// textures (~80–150 MB VRAM) after all glass rects disappear (e.g. HUD
/// auto-hide), preventing per-second texture thrashing on pointer hover/show.
pub const DEFAULT_RELEASE_HYSTERESIS: Duration = Duration::from_secs(8);

/// Analytic SDF shape rendered by `LiquidGlassPass`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum GlassShape {
    /// Pill capsule (`radius = 0.5 * min(width, height)`), matching Swift `GlassPill`.
    #[default]
    Capsule,
    /// Continuous-curvature squircle with corner radius in physical pixels
    /// (`12 pt * scale` for `GlassCard`, `5 pt * scale` for `DateTimelineScroller`).
    Squircle { radius_px: f32 },
}

/// One floating glass surface instance submitted for refractive + Dual-Kawase
/// frosted backdrop rendering prior to `Compose` (`egui` crisp text/icons).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassPrimitive {
    /// Physical-pixel `[x, y, width, height]` in window coordinates.
    pub rect_px: [f32; 4],
    /// Capsule vs continuous squircle geometry.
    pub shape: GlassShape,
    /// Swift `SurroundScheme.isLight` (`true` on `MidGrey`/`LightGrey`/`White`
    /// surrounds so glass switches to a crisp light frost for dark ink).
    pub is_light_surround: bool,
    /// `0.0..=1.0` press compression/refraction boost (`interactive = true`
    /// single-button pills only; `0.0` for multi-control toolbars/cards).
    pub interactive_press: f32,
    /// `0.0..=1.0` pointer hover highlight factor.
    pub hover: f32,
    /// Overall alpha multiplier (`0.0..=1.0`, driven by `ChromeTiming` fades).
    pub opacity: f32,
    /// Optional subtle linear-sRGB tint `[r, g, b, strength]`.
    pub tint_rgba: [f32; 4],
}

impl Default for GlassPrimitive {
    fn default() -> Self {
        Self {
            rect_px: [0.0; 4],
            shape: GlassShape::Capsule,
            is_light_surround: false,
            interactive_press: 0.0,
            hover: 0.0,
            opacity: 1.0,
            tint_rgba: [0.0, 0.0, 0.0, 0.0],
        }
    }
}

impl GlassPrimitive {
    /// Helper to build a `GlassPill` capsule from logical-point `[x, y, w, h]`
    /// and DPI `scale_factor`.
    pub fn pill_pts(rect_pt: [f32; 4], scale_factor: f32, is_light_surround: bool) -> Self {
        let s = scale_factor.max(0.5);
        Self {
            rect_px: [rect_pt[0] * s, rect_pt[1] * s, rect_pt[2] * s, rect_pt[3] * s],
            shape: GlassShape::Capsule,
            is_light_surround,
            ..Self::default()
        }
    }

    /// Helper to build a `GlassCard` squircle from logical-point `[x, y, w, h]`,
    /// corner radius in points (`12.0` default, `5.0` timeline), and `scale_factor`.
    pub fn card_pts(rect_pt: [f32; 4], radius_pt: f32, scale_factor: f32, is_light_surround: bool) -> Self {
        let s = scale_factor.max(0.5);
        Self {
            rect_px: [rect_pt[0] * s, rect_pt[1] * s, rect_pt[2] * s, rect_pt[3] * s],
            shape: GlassShape::Squircle { radius_px: (radius_pt * s).max(1.0) },
            is_light_surround,
            ..Self::default()
        }
    }
}

/// Per-window Liquid Glass & behind-window transparency configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiquidGlassConfig {
    /// User toggle in Settings -> General (default `true`).
    pub enabled: bool,
    /// System accessibility *Reduce Transparency* flag (`NSWorkspace` on macOS).
    /// When `true`, `LiquidGlassPass` skips blur/refraction and renders solid
    /// high-contrast neutral surfaces (`alpha = 1.0`).
    pub reduce_transparency: bool,
    /// Display DPI scale factor (`pixels_per_point`).
    pub scale_factor: f32,
}

impl Default for LiquidGlassConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            reduce_transparency: false,
            scale_factor: 2.0,
        }
    }
}

impl LiquidGlassConfig {
    /// True when optical refraction + Dual-Kawase blur + sidebar vibrancy are active.
    #[inline]
    pub const fn active(self) -> bool {
        self.enabled && !self.reduce_transparency
    }
}

/// WGSL source for the 3-mip Dual-Kawase blur pyramid, scene blit, and instanced
/// Liquid Glass refraction pass.
pub const WGSL: &str = include_str!("liquid_glass.wgsl");

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GlassUniforms {
    viewport_px: [f32; 2],
    scale_factor: f32,
    active_blur: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GlassInstance {
    rect_px: [f32; 4],
    /// `[radius_px, is_light_surround (0/1), interactive_press, hover]`
    params: [f32; 4],
    tint_rgba: [f32; 4],
    /// `[opacity, is_capsule (0/1), 0.0, 0.0]`
    extra: [f32; 4],
}

impl From<&GlassPrimitive> for GlassInstance {
    fn from(p: &GlassPrimitive) -> Self {
        let (radius_px, is_capsule) = match p.shape {
            GlassShape::Capsule => (0.5 * p.rect_px[2].min(p.rect_px[3]), 1.0),
            GlassShape::Squircle { radius_px } => (radius_px.max(1.0), 0.0),
        };
        Self {
            rect_px: p.rect_px,
            params: [
                radius_px,
                if p.is_light_surround { 1.0 } else { 0.0 },
                p.interactive_press.clamp(0.0, 1.0),
                p.hover.clamp(0.0, 1.0),
            ],
            tint_rgba: p.tint_rgba,
            extra: [p.opacity.clamp(0.0, 1.0), is_capsule, 0.0, 0.0],
        }
    }
}

struct BlurTargets {
    size: (u32, u32),
    _scene_tex: wgpu::Texture,
    scene_view: wgpu::TextureView,
    _down1_tex: wgpu::Texture,
    down1_view: wgpu::TextureView,
    _down2_tex: wgpu::Texture,
    down2_view: wgpu::TextureView,
    _down3_tex: wgpu::Texture,
    down3_view: wgpu::TextureView,
    _up2_tex: wgpu::Texture,
    up2_view: wgpu::TextureView,

    /// Bind groups for Kawase passes (`scene -> down1 -> down2 -> down3 -> up2`).
    bg_scene: wgpu::BindGroup,
    bg_down1: wgpu::BindGroup,
    bg_down2: wgpu::BindGroup,
    bg_down3: wgpu::BindGroup,
    /// Bind group for `fs_glass` reading `(scene, samp, uniforms, up2, down3)`.
    bg_glass: wgpu::BindGroup,
}

/// 120 Hz WGSL Liquid Glass pass with reusable `Rgba16Float` scene target and
/// 3-mip Dual-Kawase downsample/upsample pyramid (`1/2`, `1/4`, `1/8`).
pub struct LiquidGlassPass {
    scene_format: wgpu::TextureFormat,
    down_pipeline: wgpu::RenderPipeline,
    up_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    glass_pipeline: wgpu::RenderPipeline,
    single_tex_layout: wgpu::BindGroupLayout,
    glass_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniforms: wgpu::Buffer,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    instance_count: u32,
    instances_scratch: Vec<GlassInstance>,
    /// 1×1 fallback texture bound when `reduce_transparency` skips the blur pyramid.
    _dummy_tex: wgpu::Texture,
    solid_glass_bg: wgpu::BindGroup,
    targets: Option<BlurTargets>,
    active_blur: bool,
    release_hysteresis: Duration,
    idle_since: Option<Instant>,
    blur_valid_size: Option<(u32, u32)>,
}

impl LiquidGlassPass {
    /// Creates pipelines and reusable buffers for rendering Liquid Glass onto `target_format`.
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("liquid_glass"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });

        let single_tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("liquid_glass single tex"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let glass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("liquid_glass"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let single_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("liquid_glass single pl"),
            bind_group_layouts: &[Some(&single_tex_layout)],
            immediate_size: 0,
        });
        let glass_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("liquid_glass pl"),
            bind_group_layouts: &[Some(&glass_layout)],
            immediate_size: 0,
        });

        let make_fs = |label: &str, entry: &str, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&single_pl),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fullscreen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let down_pipeline = make_fs("kawase_down", "fs_kawase_down", wgpu::TextureFormat::Rgba16Float);
        let up_pipeline = make_fs("kawase_up", "fs_kawase_up", wgpu::TextureFormat::Rgba16Float);
        let blit_pipeline = make_fs("liquid_glass_blit", "fs_blit", target_format);

        let glass_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("liquid_glass"),
            layout: Some(&glass_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_glass"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GlassInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_glass"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("liquid_glass linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("liquid_glass uniforms"),
            size: std::mem::size_of::<GlassUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let instance_capacity = 64;
        let instance_buffer = make_instance_buffer(device, instance_capacity);

        let dummy_tex = make_rgba16f_target(device, "liquid_glass dummy", 1, 1);
        let dummy_view = dummy_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let solid_glass_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("liquid_glass solid"),
            layout: &glass_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&dummy_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&dummy_view) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&dummy_view) },
            ],
        });

        Self {
            scene_format: target_format,
            down_pipeline,
            up_pipeline,
            blit_pipeline,
            glass_pipeline,
            single_tex_layout,
            glass_layout,
            sampler,
            uniforms,
            instance_buffer,
            instance_capacity,
            instance_count: 0,
            instances_scratch: Vec::with_capacity(instance_capacity),
            _dummy_tex: dummy_tex,
            solid_glass_bg,
            targets: None,
            active_blur: false,
            release_hysteresis: DEFAULT_RELEASE_HYSTERESIS,
            idle_since: None,
            blur_valid_size: None,
        }
    }

    /// Ensures the offscreen `Rgba16Float` scene texture and 3-mip Dual-Kawase
    /// pyramid exist at `(width, height)`. Reallocates only on resize.
    pub fn ensure_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) -> &wgpu::TextureView {
        let size = (width.max(1), height.max(1));
        let needs_alloc = self.targets.as_ref().is_none_or(|t| t.size != size);
        if needs_alloc {
            self.blur_valid_size = None;
            let (w, h) = size;
            let (w1, h1) = ((w / 2).max(1), (h / 2).max(1));
            let (w2, h2) = ((w / 4).max(1), (h / 4).max(1));
            let (w3, h3) = ((w / 8).max(1), (h / 8).max(1));

            let scene_tex = make_target(device, "glass scene", w, h, self.scene_format);
            let down1_tex = make_rgba16f_target(device, "glass kawase down1", w1, h1);
            let down2_tex = make_rgba16f_target(device, "glass kawase down2", w2, h2);
            let down3_tex = make_rgba16f_target(device, "glass kawase down3", w3, h3);
            let up2_tex = make_rgba16f_target(device, "glass kawase up2", w2, h2);

            let scene_view = scene_tex.create_view(&Default::default());
            let down1_view = down1_tex.create_view(&Default::default());
            let down2_view = down2_tex.create_view(&Default::default());
            let down3_view = down3_tex.create_view(&Default::default());
            let up2_view = up2_tex.create_view(&Default::default());

            let bind_single = |label: &str, view: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &self.single_tex_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    ],
                })
            };

            let bg_scene = bind_single("glass bg scene", &scene_view);
            let bg_down1 = bind_single("glass bg down1", &down1_view);
            let bg_down2 = bind_single("glass bg down2", &down2_view);
            let bg_down3 = bind_single("glass bg down3", &down3_view);

            let bg_glass = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("glass main bg"),
                layout: &self.glass_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&scene_view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 2, resource: self.uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&up2_view) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&down3_view) },
                ],
            });

            self.targets = Some(BlurTargets {
                size,
                _scene_tex: scene_tex,
                scene_view,
                _down1_tex: down1_tex,
                down1_view,
                _down2_tex: down2_tex,
                down2_view,
                _down3_tex: down3_tex,
                down3_view,
                _up2_tex: up2_tex,
                up2_view,
                bg_scene,
                bg_down1,
                bg_down2,
                bg_down3,
                bg_glass,
            });
        }
        &self.targets.as_ref().expect("glass targets allocated").scene_view
    }

    /// Returns the offscreen `Rgba16Float` scene render target view once allocated.
    pub fn scene_view(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.scene_view)
    }

    /// Returns the offscreen scene texture once allocated.
    pub fn scene_texture(&self) -> Option<&wgpu::Texture> {
        self.targets.as_ref().map(|t| &t._scene_tex)
    }

    /// Releases offscreen `Rgba16Float` blur pyramid targets (~80–115 MB/window VRAM)
    /// when Liquid Glass blur is inactive (Reduce Transparency, Grid-only, or disabled).
    pub fn release_targets(&mut self) {
        self.targets = None;
        self.active_blur = false;
        self.idle_since = None;
        self.blur_valid_size = None;
    }

    /// Returns whether offscreen scene + Dual-Kawase pyramid targets are currently allocated.
    #[inline]
    pub fn has_targets(&self) -> bool {
        self.targets.is_some()
    }

    /// Returns whether optical refraction + Dual-Kawase blur is active for the current frame.
    #[inline]
    pub fn is_active_blur(&self) -> bool {
        self.active_blur
    }

    /// Overrides the idle release hysteresis duration (defaults to [`DEFAULT_RELEASE_HYSTERESIS`]).
    pub fn set_release_hysteresis(&mut self, duration: Duration) {
        self.release_hysteresis = duration;
    }

    /// Marks the pass idle for this frame (zero visible glass primitives).
    ///
    /// When `immediate_release` is `true` (e.g. Liquid Glass disabled or Reduce Transparency),
    /// frees offscreen pyramid targets immediately. Otherwise starts/advances the release
    /// hysteresis timer so auto-hiding/showing HUD pills doesn't thrash GPU allocations.
    pub fn note_idle(&mut self, now: Instant, immediate_release: bool) {
        self.active_blur = false;
        self.instance_count = 0;
        self.blur_valid_size = None;
        if immediate_release {
            self.targets = None;
            self.idle_since = None;
            return;
        }
        if self.targets.is_some() {
            let since = *self.idle_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= self.release_hysteresis {
                self.targets = None;
                self.idle_since = None;
            }
        }
    }

    /// Releases idle offscreen pyramid targets once the hysteresis timer has elapsed.
    /// Returns `true` if targets were freed.
    pub fn maybe_release_idle_targets(&mut self, now: Instant) -> bool {
        if self.targets.is_some()
            && let Some(since) = self.idle_since
            && now.saturating_duration_since(since) >= self.release_hysteresis
        {
            self.release_targets();
            return true;
        }
        false
    }

    /// Returns how long until idle offscreen pyramid targets should be released,
    /// or `None` if no targets are waiting on the hysteresis timer.
    pub fn time_until_target_release(&self, now: Instant) -> Option<Duration> {
        self.targets.as_ref()?;
        let since = self.idle_since?;
        Some(self.release_hysteresis.saturating_sub(now.saturating_duration_since(since)))
    }

    /// Returns `true` when the cached scene texture and 3-mip Dual-Kawase blur pyramid
    /// are valid for `(width, height)` and can be reused without re-blurring.
    #[inline]
    pub fn has_valid_blur(&self, size: (u32, u32)) -> bool {
        let norm = (size.0.max(1), size.1.max(1));
        self.active_blur && self.targets.is_some() && self.blur_valid_size == Some(norm)
    }

    /// Marks the cached scene/blur pyramid stale without freeing the underlying textures.
    #[inline]
    pub fn invalidate_blur(&mut self) {
        self.blur_valid_size = None;
    }

    /// Records that the offscreen scene texture and Dual-Kawase blur pyramid were just populated.
    #[inline]
    pub fn mark_blur_valid(&mut self) {
        self.blur_valid_size = self.targets.as_ref().map(|t| t.size);
    }

    /// Uploads uniforms and instanced `GlassPrimitive` data for this frame.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        config: LiquidGlassConfig,
        primitives: &[GlassPrimitive],
    ) {
        self.prepare_at(device, queue, size, config, primitives, Instant::now());
    }

    /// Time-parameterized variant of [`Self::prepare`] for deterministic hysteresis testing.
    pub fn prepare_at(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        config: LiquidGlassConfig,
        primitives: &[GlassPrimitive],
        now: Instant,
    ) {
        self.instances_scratch.clear();
        self.instances_scratch.extend(
            primitives
                .iter()
                .filter(|p| p.rect_px[2] > 0.5 && p.rect_px[3] > 0.5 && p.opacity > 0.0)
                .map(GlassInstance::from),
        );
        self.instance_count = self.instances_scratch.len() as u32;
        self.active_blur = config.active() && self.instance_count > 0;

        if self.active_blur {
            self.idle_since = None;
            self.ensure_targets(device, size.0, size.1);
        } else {
            self.blur_valid_size = None;
            if !config.active() {
                self.targets = None;
                self.idle_since = None;
            } else {
                self.note_idle(now, false);
            }
        }

        if self.instance_count == 0 {
            return;
        }

        let u = GlassUniforms {
            viewport_px: [size.0.max(1) as f32, size.1.max(1) as f32],
            scale_factor: config.scale_factor.max(0.5),
            active_blur: u32::from(self.active_blur),
        };
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));

        if self.instances_scratch.len() > self.instance_capacity {
            self.instance_capacity = self.instances_scratch.len().next_power_of_two();
            self.instance_buffer = make_instance_buffer(device, self.instance_capacity);
        }
        queue.write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&self.instances_scratch));
    }

    /// Encodes the 3-mip Dual-Kawase downsample + upsample pyramid passes
    /// (`scene -> 1/2 -> 1/4 -> 1/8 -> 1/4 -> 1/2`). No-op when blur is inactive.
    pub fn encode_blur(&self, encoder: &mut wgpu::CommandEncoder) {
        if !self.active_blur {
            return;
        }
        let Some(t) = self.targets.as_ref() else { return };
        let run = |enc: &mut wgpu::CommandEncoder,
                   label: &str,
                   pipe: &wgpu::RenderPipeline,
                   bg: &wgpu::BindGroup,
                   dst: &wgpu::TextureView| {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: dst,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        };

        run(encoder, "kawase down 1/2", &self.down_pipeline, &t.bg_scene, &t.down1_view);
        run(encoder, "kawase down 1/4", &self.down_pipeline, &t.bg_down1, &t.down2_view);
        run(encoder, "kawase down 1/8", &self.down_pipeline, &t.bg_down2, &t.down3_view);
        run(encoder, "kawase up 1/4", &self.up_pipeline, &t.bg_down3, &t.up2_view);
    }

    /// Blits the offscreen `Rgba16Float` scene texture onto the active render pass.
    pub fn draw_scene_blit(&self, pass: &mut wgpu::RenderPass<'_>) {
        if !self.active_blur {
            return;
        }
        let Some(t) = self.targets.as_ref() else { return };
        pass.set_pipeline(&self.blit_pipeline);
        pass.set_bind_group(0, &t.bg_scene, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Draws all prepared `GlassPrimitive` instances into the active render pass
    /// (call before `Compose::draw`).
    pub fn draw_primitives(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.instance_count == 0 {
            return;
        }
        let bg = if self.active_blur {
            match self.targets.as_ref() {
                Some(t) => &t.bg_glass,
                None => &self.solid_glass_bg,
            }
        } else {
            &self.solid_glass_bg
        };
        pass.set_pipeline(&self.glass_pipeline);
        pass.set_bind_group(0, bg, &[]);
        pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
        pass.draw(0..4, 0..self.instance_count);
    }
}

fn make_rgba16f_target(device: &wgpu::Device, label: &str, width: u32, height: u32) -> wgpu::Texture {
    make_target(device, label, width, height, wgpu::TextureFormat::Rgba16Float)
}

fn make_target(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn make_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("liquid_glass instances"),
        size: (capacity * std::mem::size_of::<GlassInstance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GpuContext;

    #[test]
    fn glass_release_hysteresis_and_idle_bypass() {
        let Ok(gpu) = GpuContext::new_headless() else {
            return;
        };
        let mut pass = LiquidGlassPass::new(&gpu.device, wgpu::TextureFormat::Rgba16Float);
        let cfg = LiquidGlassConfig::default();
        let pill = GlassPrimitive::pill_pts([20.0, 20.0, 120.0, 32.0], 2.0, false);
        let t0 = Instant::now();

        // 1. Active glass allocates pyramid targets.
        pass.prepare_at(&gpu.device, &gpu.queue, (640, 480), cfg, &[pill], t0);
        assert!(pass.has_targets());
        assert!(pass.is_active_blur());
        assert!(pass.time_until_target_release(t0).is_none());

        // 2. Zero glass rects (HUD auto-hide) skips blur immediately but retains targets for 8s.
        let t1 = t0 + Duration::from_secs(1);
        pass.note_idle(t1, false);
        assert!(!pass.is_active_blur());
        assert!(pass.has_targets(), "targets must stay warm during hysteresis window");
        assert!(pass.time_until_target_release(t1).is_some());

        // 3. Still warm at t1 + 7s (before 8s hysteresis).
        let t2 = t1 + Duration::from_secs(7);
        assert!(!pass.maybe_release_idle_targets(t2));
        assert!(pass.has_targets());

        // 4. HUD reappears before 8s: cancels hysteresis timer without reallocation.
        let scene_ptr_before = pass.scene_texture().map(|t| t as *const wgpu::Texture);
        pass.prepare_at(&gpu.device, &gpu.queue, (640, 480), cfg, &[pill], t2);
        assert!(pass.is_active_blur());
        assert!(pass.has_targets());
        assert!(pass.time_until_target_release(t2).is_none());
        assert_eq!(
            pass.scene_texture().map(|t| t as *const wgpu::Texture),
            scene_ptr_before,
            "reappearing glass within hysteresis must reuse existing targets"
        );

        // 5. All-invisible primitives (opacity == 0) bypass blur and start hysteresis.
        let hidden = GlassPrimitive { opacity: 0.0, ..pill };
        let t3 = t2 + Duration::from_secs(1);
        pass.prepare_at(&gpu.device, &gpu.queue, (640, 480), cfg, &[hidden], t3);
        assert!(!pass.is_active_blur());
        assert!(pass.has_targets());

        // 6. Once 8s elapses with no glass, targets are freed to reclaim VRAM.
        let t4 = t3 + DEFAULT_RELEASE_HYSTERESIS;
        assert!(pass.maybe_release_idle_targets(t4));
        assert!(!pass.has_targets());

        // 7. Explicit Reduce Transparency frees targets immediately.
        pass.prepare_at(&gpu.device, &gpu.queue, (640, 480), cfg, &[pill], t4);
        assert!(pass.has_targets());
        let reduced = LiquidGlassConfig { reduce_transparency: true, ..cfg };
        pass.prepare_at(&gpu.device, &gpu.queue, (640, 480), reduced, &[pill], t4);
        assert!(!pass.is_active_blur());
        assert!(!pass.has_targets());
    }
}
