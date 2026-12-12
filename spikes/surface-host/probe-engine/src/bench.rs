//! Command-line options and the result line every host prints, so runs compare.

use crate::{FrameStats, SurfaceInfo};

#[derive(Clone, Debug)]
pub struct BenchArgs {
    /// Seconds to record after the warm-up.
    pub seconds: f64,
    pub warmup: f64,
    /// "hdr", "sdr" or "keep".
    pub screen: String,
    /// Ask the engine for an extended-range surface.
    pub hdr: bool,
    /// Animate toolkit chrome over the surface while recording.
    pub animate_chrome: bool,
    /// Skip the engine surface entirely, to measure the toolkit alone.
    pub no_surface: bool,
    /// Add the inspector stand-in (histogram, sliders, metadata rows) that
    /// changes every frame, to load the toolkit's layout and paint.
    pub heavy_chrome: bool,
}

impl BenchArgs {
    pub fn parse() -> Self {
        let mut args = BenchArgs {
            seconds: 12.0,
            warmup: 3.0,
            screen: "hdr".into(),
            hdr: true,
            animate_chrome: true,
            no_surface: false,
            heavy_chrome: false,
        };
        // Every host parses its arguments first thing on the main thread.
        usage::mark_main_thread();
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--seconds" => args.seconds = it.next().and_then(|v| v.parse().ok()).unwrap_or(12.0),
                "--warmup" => args.warmup = it.next().and_then(|v| v.parse().ok()).unwrap_or(3.0),
                "--screen" => args.screen = it.next().unwrap_or_else(|| "hdr".into()),
                "--sdr-surface" => args.hdr = false,
                "--still-chrome" => args.animate_chrome = false,
                "--no-surface" => args.no_surface = true,
                "--heavy-chrome" => args.heavy_chrome = true,
                other => eprintln!("ignoring unknown argument {other}"),
            }
        }
        args
    }
}

/// Headroom samples taken on the main thread while the run records.
#[derive(Clone, Debug, Default)]
pub struct HeadroomSamples {
    pub current: Vec<f64>,
    pub potential: f64,
}

impl HeadroomSamples {
    pub fn max_current(&self) -> f64 {
        self.current.iter().copied().fold(0.0, f64::max)
    }
}

fn num(v: f64) -> String {
    if v.is_finite() { format!("{v:.3}") } else { "null".into() }
}

/// One JSON object on one line, prefixed so it is easy to grep out of logs.
#[allow(clippy::too_many_arguments)]
pub fn report(
    host: &str,
    args: &BenchArgs,
    screen_name: &str,
    screen_fps: i64,
    screen_scale: f64,
    surface_px: (u32, u32),
    info: Option<&SurfaceInfo>,
    stats: Option<&FrameStats>,
    headroom: &HeadroomSamples,
    extra: &[(&str, String)],
) -> String {
    let mut out = String::from("RESULT {");
    out += &format!("\"host\":\"{host}\"");
    out += &format!(",\"screen\":\"{}\"", screen_name.replace('"', "'"));
    out += &format!(",\"screen_fps\":{screen_fps}");
    out += &format!(",\"screen_scale\":{}", num(screen_scale));
    out += &format!(",\"surface_px\":[{},{}]", surface_px.0, surface_px.1);
    out += &format!(",\"animate_chrome\":{}", args.animate_chrome);
    out += &format!(",\"heavy_chrome\":{}", args.heavy_chrome);
    out += &format!(",\"no_surface\":{}", args.no_surface);
    if let Some(info) = info {
        out += &format!(",\"adapter\":\"{}\"", info.adapter);
        out += &format!(",\"backend\":\"{}\"", info.backend);
        out += &format!(",\"format\":\"{:?}\"", info.format);
        out += &format!(",\"color_space\":\"{:?}\"", info.color_space);
        out += &format!(",\"extended_range\":{}", info.extended_range);
    }
    if let Some(s) = stats {
        out += &format!(",\"frames\":{}", s.frames);
        out += &format!(",\"seconds\":{}", num(s.seconds));
        out += &format!(
            ",\"fps\":{}",
            num(if s.seconds > 0.0 { s.frames as f64 / s.seconds } else { 0.0 })
        );
        out += &format!(",\"interval_ms\":{{\"p50\":{},\"p95\":{},\"p99\":{},\"max\":{}}}",
            num(s.interval_ms_p50), num(s.interval_ms_p95), num(s.interval_ms_p99), num(s.interval_ms_max));
        out += &format!(",\"late_frames\":{}", s.late_frames);
        out += &format!(",\"cpu_ms\":{{\"p50\":{},\"p99\":{}}}", num(s.cpu_ms_p50), num(s.cpu_ms_p99));
        out += &format!(",\"acquire_ms\":{{\"p50\":{},\"p99\":{}}}", num(s.acquire_ms_p50), num(s.acquire_ms_p99));
    }
    out += &format!(",\"edr_potential\":{}", num(headroom.potential));
    out += &format!(",\"edr_current_max\":{}", num(headroom.max_current()));
    for (key, value) in extra {
        out += &format!(",\"{key}\":{value}");
    }
    for (key, value) in usage::summary() {
        out += &format!(",\"{key}\":{value}");
    }
    out += "}";
    out
}

/// What the whole process, and the main thread alone, cost while recording.
///
/// The main thread is where every toolkit lays out and paints its chrome; the
/// engine presents from its own thread, so main-thread CPU is the toolkit's
/// cost. Process CPU adds the engine and any toolkit helper threads. GPU
/// utilisation is the system-wide figure from `ioreg`, sampled twice a second.
pub mod usage {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);
    static START: Mutex<Option<Snapshot>> = Mutex::new(None);
    static GPU: Mutex<Option<GpuSampler>> = Mutex::new(None);

    #[derive(Clone, Copy)]
    struct Snapshot {
        at: Instant,
        process_cpu_s: f64,
        main_cpu_s: f64,
    }

    struct GpuSampler {
        stop: Arc<AtomicBool>,
        samples: Arc<Mutex<Vec<f64>>>,
    }

    /// Remembers the calling thread as the main thread.
    pub fn mark_main_thread() {
        #[cfg(target_os = "macos")]
        unsafe {
            MAIN_THREAD.store(libc::pthread_mach_thread_np(libc::pthread_self()), Ordering::Relaxed);
        }
    }

    fn process_cpu_s() -> f64 {
        unsafe {
            let mut ru: libc::rusage = std::mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut ru);
            let tv = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
            tv(ru.ru_utime) + tv(ru.ru_stime)
        }
    }

    fn main_cpu_s() -> f64 {
        #[cfg(target_os = "macos")]
        unsafe {
            let port = MAIN_THREAD.load(Ordering::Relaxed);
            if port == 0 {
                return f64::NAN;
            }
            let mut info: libc::thread_basic_info = std::mem::zeroed();
            let mut count = (std::mem::size_of::<libc::thread_basic_info>() / std::mem::size_of::<libc::integer_t>())
                as libc::mach_msg_type_number_t;
            let kr = libc::thread_info(
                port,
                libc::THREAD_BASIC_INFO as libc::thread_flavor_t,
                &mut info as *mut libc::thread_basic_info as libc::thread_info_t,
                &mut count,
            );
            if kr != 0 {
                return f64::NAN;
            }
            let tv = |t: libc::time_value_t| t.seconds as f64 + t.microseconds as f64 / 1e6;
            tv(info.user_time) + tv(info.system_time)
        }
        #[cfg(not(target_os = "macos"))]
        f64::NAN
    }

    /// Physical footprint now and at its peak, in MB.
    pub fn footprint_mb() -> (f64, f64) {
        #[cfg(target_os = "macos")]
        unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let ok = libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V4,
                &mut info as *mut libc::rusage_info_v4 as *mut libc::rusage_info_t,
            );
            if ok == 0 {
                return (
                    info.ri_phys_footprint as f64 / 1_048_576.0,
                    info.ri_lifetime_max_phys_footprint as f64 / 1_048_576.0,
                );
            }
        }
        (f64::NAN, f64::NAN)
    }

    fn gpu_utilisation() -> Option<f64> {
        let out = std::process::Command::new("ioreg")
            .args(["-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let key = "\"Device Utilization %\"=";
        let at = text.find(key)? + key.len();
        let digits: String = text[at..].chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    }

    /// Starts the measurement window. Called by `BenchRun` when recording begins.
    pub fn begin() {
        *START.lock().unwrap() = Some(Snapshot {
            at: Instant::now(),
            process_cpu_s: process_cpu_s(),
            main_cpu_s: main_cpu_s(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(Mutex::new(Vec::new()));
        {
            let stop = stop.clone();
            let samples = samples.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Some(v) = gpu_utilisation() {
                        samples.lock().unwrap().push(v);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            });
        }
        *GPU.lock().unwrap() = Some(GpuSampler { stop, samples });
    }

    fn num(v: f64) -> String {
        if v.is_finite() { format!("{v:.3}") } else { "null".into() }
    }

    /// Fields for the result line. Empty if recording never began.
    pub fn summary() -> Vec<(&'static str, String)> {
        let Some(start) = *START.lock().unwrap() else { return Vec::new() };
        let seconds = start.at.elapsed().as_secs_f64();
        let process = (process_cpu_s() - start.process_cpu_s) / seconds * 100.0;
        let main = (main_cpu_s() - start.main_cpu_s) / seconds * 100.0;
        let (now, peak) = footprint_mb();
        let gpu = GPU.lock().unwrap().take().map(|g| {
            g.stop.store(true, Ordering::Relaxed);
            let s = g.samples.lock().unwrap();
            if s.is_empty() { f64::NAN } else { s.iter().sum::<f64>() / s.len() as f64 }
        });
        vec![
            ("usage_seconds", num(seconds)),
            ("process_cpu_pct", num(process)),
            ("main_cpu_pct", num(main)),
            ("gpu_util_pct", num(gpu.unwrap_or(f64::NAN))),
            ("footprint_mb", num(now)),
            ("footprint_peak_mb", num(peak)),
        ]
    }
}

/// Drives warm-up, recording and the end of a run. The host calls `tick` from
/// its main thread a few times a second.
pub struct BenchRun {
    pub args: BenchArgs,
    started: std::time::Instant,
    recording: bool,
    pub headroom: HeadroomSamples,
}

impl BenchRun {
    pub fn new(args: BenchArgs) -> Self {
        Self {
            args,
            started: std::time::Instant::now(),
            recording: false,
            headroom: HeadroomSamples::default(),
        }
    }

    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Returns true once the run is over and the host should report and quit.
    pub fn tick(&mut self, probe: Option<&crate::Probe>, edr_current: f64, edr_potential: f64) -> bool {
        let elapsed = self.started.elapsed().as_secs_f64();
        if !self.recording && elapsed >= self.args.warmup {
            self.recording = true;
            usage::begin();
            if let Some(probe) = probe {
                probe.begin_recording();
            }
        }
        if self.recording {
            self.headroom.current.push(edr_current);
            self.headroom.potential = edr_potential;
        }
        elapsed >= self.args.warmup + self.args.seconds
    }
}
