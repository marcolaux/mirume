//! The GPU side of a window, in the "direct" layout (plan, section 1).
//!
//! One device for the app, and per window one `Rgba16Float` swapchain in
//! extended linear sRGB, owned by that window's **render thread**. Each frame
//! the render thread
//!
//! 1. clears the swapchain image,
//! 2. lets the content [`Layer`] (viewer, grid, edit canvas) draw into the
//!    content rectangle, and
//! 3. composites the chrome over it: the UI's 8-bit premultiplied texture,
//!    linearised in the shader.
//!
//! The main thread never touches the swapchain. It renders the chrome into a
//! texture only when the chrome changed and hands it over with
//! [`WindowRenderer::update`]. Frames are drawn only while something moves:
//! an idle window presents nothing.
//!
//! Ordering: the main thread's chrome submission and the render thread's
//! frame submission go to the same queue, which executes them in submission
//! order, so a frame composites either the old chrome or the new one, never
//! a half-drawn texture.

mod compose;
pub mod liquid_glass;
pub mod stats;
pub mod test_pattern;

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use wgpu;

pub use liquid_glass::{GlassPrimitive, GlassShape, LiquidGlassConfig, LiquidGlassPass};
pub use stats::FrameStats;

/// The format the chrome texture must have.
pub const CHROME_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[derive(Debug)]
pub struct GpuError(pub String);

impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GpuError {}

/// The app's one device.
pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl GpuContext {
    /// Creates the device, compatible with a first window's surface. On macOS
    /// call this on the main thread: the surface is created here.
    pub fn new(target: impl Into<wgpu::SurfaceTarget<'static>>) -> Result<(Arc<Self>, wgpu::Surface<'static>), GpuError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(target).map_err(|e| GpuError(format!("surface: {e}")))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| GpuError(format!("adapter: {e}")))?;
        let (device, queue) = Self::device(&adapter)?;
        Ok((Arc::new(Self { instance, adapter, device, queue }), surface))
    }

    /// Creates the device without a window, so it can start on a background
    /// thread at launch while the event loop and the first window are made.
    /// Check [`Self::supports`] once the first surface exists.
    pub fn new_headless() -> Result<Arc<Self>, GpuError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            ..Default::default()
        }))
        .map_err(|e| GpuError(format!("adapter: {e}")))?;
        let (device, queue) = Self::device(&adapter)?;
        Ok(Arc::new(Self { instance, adapter, device, queue }))
    }

    /// Whether this device can present to `surface`.
    pub fn supports(&self, surface: &wgpu::Surface<'_>) -> bool {
        self.adapter.is_surface_supported(surface)
    }

    fn device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue), GpuError> {
        let limits = adapter.limits();
        // Enable 16-bit unorm textures when the GPU supports them so 10-bit
        // video planes (P010 / VideoToolbox x420) import zero-copy.
        let required_features = adapter.features() & wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("mirume"),
            required_features,
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: limits.max_texture_dimension_2d,
                max_texture_array_layers: limits.max_texture_array_layers,
                max_buffer_size: limits.max_buffer_size,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }))
        .map_err(|e| GpuError(format!("device: {e}")))
    }

    /// Creates a surface for another window.
    pub fn create_surface(&self, target: impl Into<wgpu::SurfaceTarget<'static>>) -> Result<wgpu::Surface<'static>, GpuError> {
        self.instance.create_surface(target).map_err(|e| GpuError(format!("surface: {e}")))
    }

    pub fn adapter_name(&self) -> String {
        self.adapter.get_info().name
    }
}

/// A rectangle in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PxRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl PxRect {
    pub fn is_empty(&self) -> bool {
        self.w < 1.0 || self.h < 1.0
    }

    /// Clamped to a `width` × `height` target.
    fn clamp(self, width: u32, height: u32) -> Self {
        let x = self.x.clamp(0.0, width as f32);
        let y = self.y.clamp(0.0, height as f32);
        let w = self.w.min(width as f32 - x).max(0.0);
        let h = self.h.min(height as f32 - y).max(0.0);
        Self { x, y, w, h }
    }
}

/// What a layer is told each frame.
pub struct FrameInfo<'a> {
    pub gpu: &'a GpuContext,
    pub format: wgpu::TextureFormat,
    /// True when the swapchain is extended-range (values above 1.0 show as HDR).
    pub extended: bool,
    pub viewport: PxRect,
    pub time: Duration,
}

/// Content drawn by the render thread under the chrome.
pub trait Layer: Send {
    /// Uploads uniforms; called before the frame's render pass begins.
    fn prepare(&mut self, frame: &FrameInfo<'_>);
    /// Draws into the pass. Viewport and scissor are already set to the
    /// content rectangle.
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>);
    /// Whether the layer wants another frame (an animation, playback).
    fn animating(&self) -> bool;
    /// Starts or stops an animation, for layers that have one.
    fn set_animating(&mut self, _on: bool) {}
}

/// A layer that draws nothing.
pub struct EmptyLayer;

impl Layer for EmptyLayer {
    fn prepare(&mut self, _: &FrameInfo<'_>) {}
    fn draw(&self, _: &mut wgpu::RenderPass<'_>) {}
    fn animating(&self) -> bool {
        false
    }
}

/// One atomic change from the main thread. Fields left `None` keep their value.
#[derive(Default)]
pub struct FrameUpdate {
    /// The swapchain size in physical pixels.
    pub size: Option<(u32, u32)>,
    /// The chrome texture (format [`CHROME_FORMAT`], same size as the swapchain).
    pub chrome: Option<Arc<wgpu::TextureView>>,
    /// Where the layer draws, in physical pixels.
    pub content: Option<PxRect>,
}

type LayerMessage = Box<dyn FnOnce(&mut Box<dyn Layer>) + Send>;
type FrameSyncHook = Box<dyn FnOnce() + Send>;

struct State {
    running: bool,
    size: (u32, u32),
    size_dirty: bool,
    chrome: Option<Arc<wgpu::TextureView>>,
    content: PxRect,
    /// Highest update ticket handed out, and the highest one presented.
    ticket: u64,
    presented_ticket: u64,
    dirty: bool,
    scene_dirty: bool,
    messages: Vec<LayerMessage>,
    sync_hooks: Vec<FrameSyncHook>,
    /// Minimum time between presents (a frame-rate cap); zero for none.
    min_interval: Duration,
    glass_config: LiquidGlassConfig,
    glass_primitives: Vec<GlassPrimitive>,
}

impl State {
    fn apply(&mut self, update: FrameUpdate, sync: Option<FrameSyncHook>) -> u64 {
        if let Some((w, h)) = update.size {
            let size = (w.max(1), h.max(1));
            if size != self.size {
                self.size = size;
                self.size_dirty = true;
                self.scene_dirty = true;
            }
        }
        if let Some(chrome) = update.chrome {
            self.chrome = Some(chrome);
        }
        if let Some(content) = update.content
            && content != self.content
        {
            self.content = content;
            self.scene_dirty = true;
        }
        if let Some(hook) = sync {
            self.sync_hooks.push(hook);
            self.scene_dirty = true;
        }
        self.ticket += 1;
        self.dirty = true;
        self.ticket
    }
}

struct Shared {
    gpu: Arc<GpuContext>,
    surface: wgpu::Surface<'static>,
    format: wgpu::TextureFormat,
    extended: bool,
    present_mode: wgpu::PresentMode,
    state: Mutex<State>,
    wake: Condvar,
    presented: Condvar,
    stats: stats::Recorder,
    on_present: Mutex<Option<PresentHook>>,
}

type PresentHook = Box<dyn Fn(u64) + Send>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Options for a window's swapchain.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceOptions {
    /// Ask for `Rgba16Float` + extended linear sRGB (falls back to 8-bit sRGB).
    pub hdr: bool,
    pub present_mode: wgpu::PresentMode,
}

impl Default for SurfaceOptions {
    fn default() -> Self {
        Self { hdr: true, present_mode: wgpu::PresentMode::Fifo }
    }
}

/// The render side of one window.
pub struct WindowRenderer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl WindowRenderer {
    /// Configures the surface and starts the window's render thread.
    pub fn new(
        gpu: Arc<GpuContext>,
        surface: wgpu::Surface<'static>,
        size: (u32, u32),
        options: SurfaceOptions,
        make_layer: impl FnOnce(&GpuContext, wgpu::TextureFormat, bool) -> Box<dyn Layer>,
        name: &str,
    ) -> Result<Self, GpuError> {
        let caps = surface.get_capabilities(&gpu.adapter);
        let float_ok = caps.format_capabilities.iter().any(|c| {
            c.format == wgpu::TextureFormat::Rgba16Float && c.color_spaces.contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
        });
        let extended = options.hdr && float_ok;
        let (w, h) = (size.0.max(1), size.1.max(1));
        let mut config = surface
            .get_default_config(&gpu.adapter, w, h)
            .ok_or_else(|| GpuError("the surface is not supported by the adapter".into()))?;
        if extended {
            config.format = wgpu::TextureFormat::Rgba16Float;
            config.color_space = wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
        } else if let Some(srgb) = caps.formats.iter().find(|f| f.is_srgb()) {
            config.format = *srgb;
        }
        config.present_mode = options.present_mode;
        config.desired_maximum_frame_latency = 2;
        if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        } else if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PostMultiplied) {
            config.alpha_mode = wgpu::CompositeAlphaMode::PostMultiplied;
        } else if let Some(&first) = caps.alpha_modes.first() {
            config.alpha_mode = first;
        }
        configure(&gpu, &surface, &config);
        let format = config.format;
        let layer = make_layer(&gpu, format, extended);
        let shared = Arc::new(Shared {
            gpu,
            surface,
            format,
            extended,
            present_mode: options.present_mode,
            state: Mutex::new(State {
                running: true,
                size: (w, h),
                size_dirty: false,
                chrome: None,
                content: PxRect::default(),
                ticket: 0,
                presented_ticket: 0,
                dirty: true,
                scene_dirty: true,
                messages: Vec::new(),
                sync_hooks: Vec::new(),
                min_interval: Duration::ZERO,
                glass_config: LiquidGlassConfig::default(),
                glass_primitives: Vec::new(),
            }),
            wake: Condvar::new(),
            presented: Condvar::new(),
            stats: stats::Recorder::default(),
            on_present: Mutex::new(None),
        });
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name(format!("mirume-render-{name}"))
            .spawn(move || {
                raise_priority();
                render_loop(thread_shared, layer, config)
            })
            .map_err(|e| GpuError(format!("render thread: {e}")))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.shared.format
    }

    pub fn extended(&self) -> bool {
        self.shared.extended
    }

    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.shared.present_mode
    }

    pub fn gpu(&self) -> &Arc<GpuContext> {
        &self.shared.gpu
    }

    /// The display's HDR state. On macOS, call on the main thread.
    pub fn display_hdr_info(&self) -> wgpu::DisplayHdrInfo {
        self.shared.surface.display_hdr_info(&self.shared.gpu.adapter)
    }

    /// Hands over a change and asks for a frame. Returns a ticket for
    /// [`Self::wait_presented`].
    pub fn update(&self, update: FrameUpdate) -> u64 {
        self.update_inner(update, None)
    }

    /// Hands over a [`FrameUpdate`] atomically alongside a render-thread commit
    /// callback (`sync`) that runs right before the matching frame's
    /// [`Layer::prepare`], guaranteeing chrome, content rect, and layer/model
    /// state swap on the exact same presented frame.
    pub fn update_with_sync(
        &self,
        update: FrameUpdate,
        sync: impl FnOnce() + Send + 'static,
    ) -> u64 {
        self.update_inner(update, Some(Box::new(sync)))
    }

    fn update_inner(&self, update: FrameUpdate, sync: Option<FrameSyncHook>) -> u64 {
        let mut st = lock(&self.shared.state);
        let ticket = st.apply(update, sync);
        drop(st);
        self.shared.wake.notify_one();
        ticket
    }

    /// Sets the per-window Liquid Glass configuration and floating glass
    /// primitive instances, applied atomically on the next frame.
    pub fn set_liquid_glass(&self, config: LiquidGlassConfig, primitives: Vec<GlassPrimitive>) {
        let mut st = lock(&self.shared.state);
        if st.glass_config != config || st.glass_primitives != primitives {
            st.glass_config = config;
            st.glass_primitives = primitives;
            st.dirty = true;
            drop(st);
            self.shared.wake.notify_one();
        }
    }

    /// Asks for one frame without changing anything.
    pub fn request_frame(&self) {
        let mut st = lock(&self.shared.state);
        st.dirty = true;
        st.scene_dirty = true;
        drop(st);
        self.shared.wake.notify_one();
    }

    /// Changes the layer on the render thread (parameters, or a new layer).
    pub fn with_layer(&self, f: impl FnOnce(&mut Box<dyn Layer>) + Send + 'static) {
        lock(&self.shared.state).messages.push(Box::new(f));
        self.shared.wake.notify_one();
    }

    /// Calls `hook` on the render thread after every present, with the
    /// number of frames presented so far. Keep it cheap: it runs inside the
    /// frame loop (the app uses it to wake its event loop once, at the first
    /// frame).
    pub fn set_present_hook(&self, hook: impl Fn(u64) + Send + 'static) {
        *lock(&self.shared.on_present) = Some(Box::new(hook));
    }

    /// Caps the frame rate while something moves (`None`: the display's rate).
    pub fn set_max_fps(&self, fps: Option<f32>) {
        lock(&self.shared.state).min_interval = fps.filter(|f| *f > 0.0).map(|f| Duration::from_secs_f32(1.0 / f)).unwrap_or_default();
    }

    /// Waits until the frame carrying `ticket` was presented. Used during a
    /// live resize so the window frame and its contents change together.
    pub fn wait_presented(&self, ticket: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = lock(&self.shared.state);
        while st.presented_ticket < ticket && st.running {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            st = self.shared.presented.wait_timeout(st, deadline - now).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
        }
        true
    }

    /// The highest update ticket presented so far.
    pub fn presented_ticket(&self) -> u64 {
        lock(&self.shared.state).presented_ticket
    }

    /// Starts recording frame intervals, discarding earlier samples.
    pub fn begin_recording(&self) {
        self.shared.stats.begin();
    }

    pub fn stats(&self) -> FrameStats {
        self.shared.stats.summary()
    }

    /// Frames presented since the window opened.
    pub fn presents(&self) -> u64 {
        self.shared.stats.presents()
    }

    /// Stops the render thread and waits for it.
    pub fn stop(&mut self) {
        lock(&self.shared.state).running = false;
        self.shared.wake.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for WindowRenderer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Gives the render thread the main thread's priority. A plain thread gets the
/// default class, which macOS may move to the efficiency cores under load,
/// where a frame can miss its vsync while the main thread is fine.
fn raise_priority() {
    #[cfg(target_vendor = "apple")]
    // SAFETY: sets the calling thread's own QoS class; no pointers involved.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

/// Configures a surface, retrying while another thread submits.
///
/// wgpu waits for the queue to drain before reconfiguring and fails with
/// "Failed to wait for GPU to come idle" if a submission lands meanwhile, which
/// happens whenever the main thread hands over a chrome frame (or another
/// window's render thread draws) during a resize. That error is harmless, but
/// uncaught it panics the render thread, so it is caught here and retried.
fn configure(gpu: &GpuContext, surface: &wgpu::Surface<'static>, config: &wgpu::SurfaceConfiguration) {
    for attempt in 0..20 {
        let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        surface.configure(&gpu.device, config);
        let Some(error) = pollster::block_on(scope.pop()) else { return };
        if attempt == 19 {
            eprintln!("surface configure failed: {error}");
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn render_loop(shared: Arc<Shared>, mut layer: Box<dyn Layer>, mut config: wgpu::SurfaceConfiguration) {
    let epoch = Instant::now();
    let gpu = shared.gpu.clone();
    let compose = compose::Compose::new(&gpu.device, shared.format);
    let mut glass = LiquidGlassPass::new(&gpu.device, shared.format);
    let mut chrome_bind: Option<(Arc<wgpu::TextureView>, wgpu::BindGroup)> = None;
    // Diagnostics: draw the photo without the chrome pass, to measure its cost.
    let skip_chrome = std::env::var_os("MIRUME_DIAG_NO_CHROME_PASS").is_some();
    let mut continuous = false;
    let mut last_present: Option<Instant> = None;

    loop {
        // Wait for work: a change from the main thread, or a moving layer.
        let (size_dirty, scene_dirty, size, chrome, content, ticket, min_interval, glass_config, glass_primitives, sync_hooks) = {
            let mut st = lock(&shared.state);
            loop {
                if !st.running {
                    return;
                }
                if !st.messages.is_empty() {
                    let messages = std::mem::take(&mut st.messages);
                    drop(st);
                    for m in messages {
                        m(&mut layer);
                    }
                    st = lock(&shared.state);
                    st.dirty = true;
                    st.scene_dirty = true;
                    continue;
                }
                if st.dirty || layer.animating() {
                    break;
                }
                continuous = false;
                if let Some(rem) = glass.time_until_target_release(Instant::now()) {
                    if rem.is_zero() {
                        drop(st);
                        glass.maybe_release_idle_targets(Instant::now());
                        st = lock(&shared.state);
                        continue;
                    }
                    let (guard, _) = shared.wake.wait_timeout(st, rem).unwrap_or_else(|e| e.into_inner());
                    st = guard;
                    if !st.dirty && st.messages.is_empty() && st.running {
                        drop(st);
                        glass.maybe_release_idle_targets(Instant::now());
                        st = lock(&shared.state);
                    }
                } else {
                    st = shared.wake.wait(st).unwrap_or_else(|e| e.into_inner());
                }
            }
            st.dirty = false;
            let size_dirty = std::mem::take(&mut st.size_dirty);
            let scene_dirty = std::mem::take(&mut st.scene_dirty) || size_dirty || layer.animating();
            let sync_hooks = std::mem::take(&mut st.sync_hooks);
            (
                size_dirty,
                scene_dirty,
                st.size,
                st.chrome.clone(),
                st.content,
                st.ticket,
                st.min_interval,
                st.glass_config,
                st.glass_primitives.clone(),
                sync_hooks,
            )
        };

        for hook in sync_hooks {
            hook();
        }

        // A frame-rate cap: wait out the rest of the interval (a few hundred
        // microseconds early, so the present still lands on the vsync).
        if !min_interval.is_zero() && let Some(last) = last_present {
            let due = last + min_interval.saturating_sub(Duration::from_micros(1500));
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
        }

        if size_dirty {
            config.width = size.0;
            config.height = size.1;
            configure(&gpu, &shared.surface, &config);
        }

        let a0 = Instant::now();
        let frame = match shared.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                // Hidden, minimised, or not on screen yet. Keep the frame
                // pending and sleep until the main thread wakes us (it calls
                // `request_frame` when the window becomes visible), checking
                // again now and then in case that signal never comes.
                continuous = false;
                let mut st = lock(&shared.state);
                st.dirty = true;
                if scene_dirty {
                    st.scene_dirty = true;
                }
                if st.running {
                    let _ = shared.wake.wait_timeout(st, Duration::from_millis(250));
                }
                continue;
            }
            _ => {
                configure(&gpu, &shared.surface, &config);
                let mut st = lock(&shared.state);
                st.dirty = true;
                st.scene_dirty = true;
                continue;
            }
        };
        let acquired = Instant::now();

        if let Some(view) = &chrome
            && !chrome_bind.as_ref().is_some_and(|(v, _)| Arc::ptr_eq(v, view))
        {
            chrome_bind = Some((view.clone(), compose.bind(&gpu.device, view)));
        }

        let target = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let viewport = content.clamp(config.width, config.height);
        let now = Instant::now();
        let has_visible_glass = glass_primitives
            .iter()
            .any(|p| p.rect_px[2] > 0.5 && p.rect_px[3] > 0.5 && p.opacity > 0.0);
        let info = FrameInfo {
            gpu: &gpu,
            format: shared.format,
            extended: shared.extended,
            viewport,
            time: epoch.elapsed(),
        };
        if !viewport.is_empty() {
            layer.prepare(&info);
        }
        if has_visible_glass {
            glass.prepare_at(&gpu.device, &gpu.queue, (config.width, config.height), glass_config, &glass_primitives, now);
        } else {
            // Skip blur passes completely when no glass rects are visible; keep pyramid
            // textures warm for the hysteresis window when glass is still enabled so
            // auto-hiding/showing HUD pills doesn't thrash ~150 MB of GPU targets.
            glass.note_idle(now, !glass_config.active());
        }
        let use_glass_blur = glass.is_active_blur();
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        if use_glass_blur {
            let need_scene_and_blur = scene_dirty || !glass.has_valid_blur((config.width, config.height));
            if need_scene_and_blur {
                // 1. Render content layer into offscreen Rgba16Float scene texture.
                if let Some(scene_view) = glass.scene_view() {
                    let mut scene_pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scene"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: scene_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    if !viewport.is_empty() {
                        scene_pass.set_viewport(viewport.x, viewport.y, viewport.w, viewport.h, 0.0, 1.0);
                        scene_pass.set_scissor_rect(
                            viewport.x as u32,
                            viewport.y as u32,
                            viewport.w as u32,
                            viewport.h as u32,
                        );
                        layer.draw(&mut scene_pass);
                    }
                }
                // 2. Build 3-mip Dual-Kawase blur pyramid.
                glass.encode_blur(&mut enc);
                glass.mark_blur_valid();
            }
            // 3. Blit scene -> composite Liquid Glass -> composite egui chrome.
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            glass.draw_scene_blit(&mut pass);
            glass.draw_primitives(&mut pass);
            if let Some((_, bind)) = chrome_bind.as_ref().filter(|_| !skip_chrome) {
                compose.draw(&mut pass, bind);
            }
        } else {
            // Fast path (no visible glass primitives) or Reduce Transparency (solid pills, zero blur cost).
            glass.invalidate_blur();
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if !viewport.is_empty() {
                pass.set_viewport(viewport.x, viewport.y, viewport.w, viewport.h, 0.0, 1.0);
                pass.set_scissor_rect(viewport.x as u32, viewport.y as u32, viewport.w as u32, viewport.h as u32);
                layer.draw(&mut pass);
                pass.set_viewport(0.0, 0.0, config.width as f32, config.height as f32, 0.0, 1.0);
                pass.set_scissor_rect(0, 0, config.width, config.height);
            }
            if has_visible_glass {
                glass.draw_primitives(&mut pass);
            }
            if let Some((_, bind)) = chrome_bind.as_ref().filter(|_| !skip_chrome) {
                compose.draw(&mut pass, bind);
            }
        }
        gpu.queue.submit([enc.finish()]);
        gpu.queue.present(frame);
        let presented = Instant::now();
        last_present = Some(presented);

        shared.stats.record(presented, acquired - a0, presented - acquired, continuous);
        continuous = layer.animating();
        {
            let mut st = lock(&shared.state);
            st.presented_ticket = st.presented_ticket.max(ticket);
        }
        shared.presented.notify_all();
        if let Some(hook) = lock(&shared.on_present).as_ref() {
            hook(shared.stats.presents());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaders_validate() {
        for (name, src) in [
            ("test_pattern", include_str!("test_pattern.wgsl")),
            ("compose", super::compose::WGSL),
            ("liquid_glass", super::liquid_glass::WGSL),
        ] {
            let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    #[test]
    fn frame_update_sync_hooks_queue_atomically_in_fifo_order() {
        let mut st = State {
            running: true,
            size: (800, 600),
            size_dirty: false,
            chrome: None,
            content: PxRect::default(),
            ticket: 0,
            presented_ticket: 0,
            dirty: false,
            scene_dirty: false,
            messages: Vec::new(),
            sync_hooks: Vec::new(),
            min_interval: Duration::ZERO,
            glass_config: LiquidGlassConfig::default(),
            glass_primitives: Vec::new(),
        };
        let log = Arc::new(Mutex::new(Vec::new()));
        let l1 = Arc::clone(&log);
        let l2 = Arc::clone(&log);

        let r1 = PxRect { x: 10.0, y: 20.0, w: 300.0, h: 400.0 };
        let t1 = st.apply(FrameUpdate { size: Some((1000, 800)), chrome: None, content: Some(r1) }, Some(Box::new(move || l1.lock().unwrap().push(1))));
        let t2 = st.apply(FrameUpdate::default(), Some(Box::new(move || l2.lock().unwrap().push(2))));
        assert_eq!((t1, t2), (1, 2));
        assert!(st.dirty);
        assert!(st.size_dirty);
        assert_eq!(st.size, (1000, 800));
        assert_eq!(st.content, r1);

        let hooks = std::mem::take(&mut st.sync_hooks);
        for h in hooks {
            h();
        }
        assert_eq!(*log.lock().unwrap(), vec![1, 2]);
    }
}
