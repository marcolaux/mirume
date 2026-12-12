//! Frame timing, recorded on the render thread.
//!
//! An interval counts only between two frames of one continuous run (the
//! layer was animating), so the gap after an idle pause is not a "late"
//! frame. A frame is late when its interval exceeds 1.5× the median, the
//! definition the toolkit comparison used (spikes/surface-host).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct FrameStats {
    pub seconds: f64,
    /// Frames presented while recording.
    pub frames: u64,
    pub interval_ms_p50: f64,
    pub interval_ms_p95: f64,
    pub interval_ms_p99: f64,
    pub interval_ms_max: f64,
    pub late_frames: usize,
    /// Render-thread CPU per frame after acquiring the image.
    pub cpu_ms_p50: f64,
    pub cpu_ms_p99: f64,
    /// Time blocked in acquiring the swapchain image (pacing wait).
    pub acquire_ms_p50: f64,
}

impl FrameStats {
    pub fn fps(&self) -> f64 {
        if self.seconds > 0.0 { self.frames as f64 / self.seconds } else { 0.0 }
    }

    pub fn to_json(&self) -> String {
        format!(
            "{{\"seconds\":{:.3},\"frames\":{},\"fps\":{:.2},\"interval_ms\":{{\"p50\":{:.3},\"p95\":{:.3},\"p99\":{:.3},\"max\":{:.3}}},\"late_frames\":{},\"render_cpu_ms\":{{\"p50\":{:.3},\"p99\":{:.3}}},\"acquire_ms_p50\":{:.3}}}",
            self.seconds,
            self.frames,
            self.fps(),
            self.interval_ms_p50,
            self.interval_ms_p95,
            self.interval_ms_p99,
            self.interval_ms_max,
            self.late_frames,
            self.cpu_ms_p50,
            self.cpu_ms_p99,
            self.acquire_ms_p50
        )
    }
}

#[derive(Default)]
struct Samples {
    started: Option<Instant>,
    last: Option<Instant>,
    frames: u64,
    intervals: Vec<f32>,
    cpu: Vec<f32>,
    acquire: Vec<f32>,
}

#[derive(Default)]
pub struct Recorder {
    presents: AtomicU64,
    recording: AtomicBool,
    samples: Mutex<Samples>,
}

fn ms(d: Duration) -> f32 {
    d.as_secs_f32() * 1000.0
}

fn pct(sorted: &[f32], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize] as f64
}

impl Recorder {
    pub fn presents(&self) -> u64 {
        self.presents.load(Ordering::Relaxed)
    }

    pub fn begin(&self) {
        let mut s = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        *s = Samples { started: Some(Instant::now()), ..Samples::default() };
        self.recording.store(true, Ordering::Release);
    }

    pub fn record(&self, presented: Instant, acquire: Duration, cpu: Duration, continuous: bool) {
        self.presents.fetch_add(1, Ordering::Relaxed);
        if !self.recording.load(Ordering::Acquire) {
            return;
        }
        let mut s = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        s.frames += 1;
        if continuous && let Some(last) = s.last {
            s.intervals.push(ms(presented - last));
        }
        s.last = Some(presented);
        s.cpu.push(ms(cpu));
        s.acquire.push(ms(acquire));
    }

    pub fn summary(&self) -> FrameStats {
        let s = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        let mut intervals = s.intervals.clone();
        let mut cpu = s.cpu.clone();
        let mut acquire = s.acquire.clone();
        let seconds = s.started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        let frames = s.frames;
        drop(s);
        for v in [&mut intervals, &mut cpu, &mut acquire] {
            v.sort_by(|a, b| a.total_cmp(b));
        }
        let median = pct(&intervals, 0.5);
        FrameStats {
            seconds,
            frames,
            interval_ms_p50: median,
            interval_ms_p95: pct(&intervals, 0.95),
            interval_ms_p99: pct(&intervals, 0.99),
            interval_ms_max: intervals.last().copied().unwrap_or(0.0) as f64,
            late_frames: intervals.iter().filter(|v| (**v as f64) > median * 1.5).count(),
            cpu_ms_p50: pct(&cpu, 0.5),
            cpu_ms_p99: pct(&cpu, 0.99),
            acquire_ms_p50: pct(&acquire, 0.5),
        }
    }
}
