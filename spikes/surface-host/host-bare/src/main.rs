//! Baseline: the engine's surface in a plain window with no toolkit at all.

use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_app_kit::NSView;
use probe_engine::bench::{BenchArgs, BenchRun, report};
use probe_engine::mac::{self, MetalView, ScreenChoice};
use probe_engine::{Probe, ProbeOptions};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

struct App {
    run: BenchRun,
    window: Option<Window>,
    metal: Option<MetalView>,
    probe: Option<Probe>,
}

fn choice(args: &BenchArgs) -> ScreenChoice {
    match args.screen.as_str() {
        "sdr" => ScreenChoice::Sdr,
        "keep" => ScreenChoice::Keep,
        _ => ScreenChoice::Hdr,
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mtm = MainThreadMarker::new().expect("main thread");
        let window = event_loop
            .create_window(Window::default_attributes().with_title("host-bare"))
            .expect("window");
        let RawWindowHandle::AppKit(handle) = window.window_handle().unwrap().as_raw() else {
            panic!("not AppKit");
        };
        let content: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        let ns_window = content.window().expect("view has a window");
        mac::place_window(mtm, &ns_window, choice(&self.run.args), 1400.0, 900.0);

        let metal = mac::make_metal_view(mtm, content.bounds(), ns_window.backingScaleFactor());
        content.addSubview(&metal.view);
        metal.sync_scale();
        let (w, h) = metal.pixel_size();
        let probe = unsafe {
            Probe::new_on_metal_layer(metal.layer_ptr(), w, h, ProbeOptions { hdr: self.run.args.hdr })
        }
        .expect("probe");
        probe.start();
        self.window = Some(window);
        self.metal = Some(metal);
        self.probe = Some(probe);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let (Some(metal), Some(probe)) = (&self.metal, &self.probe) {
                    metal.sync_scale();
                    let (w, h) = metal.pixel_size();
                    probe.resize(w, h);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(250)));
        let (Some(metal), Some(probe)) = (&self.metal, &self.probe) else {
            return;
        };
        let Some(ns_window) = metal.view.window() else { return };
        let screen = mac::screen_of(&ns_window);
        let (current, potential) = screen
            .as_ref()
            .map(|s| (s.edr_current, s.edr_potential))
            .unwrap_or((f64::NAN, f64::NAN));
        if std::env::var_os("PROBE_DEBUG").is_some() {
            eprintln!("edr current={current:.3} potential={potential:.3} | {}", mac::describe_layer(metal));
        }
        if self.run.tick(Some(probe), current, potential) {
            let stats = probe.stats();
            let screen = screen.unwrap();
            println!(
                "{}",
                report(
                    "bare",
                    &self.run.args,
                    &screen.name,
                    screen.max_fps,
                    screen.scale,
                    metal.pixel_size(),
                    Some(probe.info()),
                    Some(&stats),
                    &self.run.headroom,
                    &[("window_number", mac::window_number(&ns_window).to_string())],
                )
            );
            probe.stop();
            event_loop.exit();
        }
    }
}

fn main() {
    let args = BenchArgs::parse();
    let event_loop = EventLoop::new().expect("event loop");
    let mut app = App {
        run: BenchRun::new(args),
        window: None,
        metal: None,
        probe: None,
    };
    event_loop.run_app(&mut app).expect("run");
}
