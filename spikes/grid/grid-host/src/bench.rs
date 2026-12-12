//! The scripted benchmark: a list of operations run one after the other, one
//! frame at a time, with every frame's numbers recorded against the phase it
//! belongs to.

use std::time::Instant;

use grid_engine::{Anchor, FrameStats, Grid, Item, LoaderStats, Mode};

#[derive(Clone, Copy, Debug)]
pub enum Op {
    /// Starts a new phase. Names beginning with `_` are set-up and not reported.
    Begin(&'static str),
    SetMode(Mode),
    SetTile(f64),
    /// Scroll to a fraction of the document.
    Jump(f64),
    /// Scroll to a seeded random place.
    JumpRandom,
    /// Wait until every visible tile shows its thumbnail; records the time.
    Fill { max_s: f64 },
    /// Constant speed, in screens per second.
    Scroll { screens_per_s: f64, seconds: f64 },
    /// Exponentially slowing scroll, ends below `stop` screens per second.
    Fling { screens_per_s: f64, tau: f64, stop: f64 },
    /// Change tile size; records relayout time and how far the middle item moved.
    Zoom(f64),
    /// Re-deliver the item list (a scan tick). `new_items` are added at the top.
    Redeliver { new_items: u32 },
    /// Filmstrip arrow steps.
    Step { count: u32, interval_s: f64 },
    /// Change tile size every frame (dragging a size slider).
    TileDrag { from: f64, to: f64, seconds: f64 },
    /// Change the layout width every frame (a window resize, layout only).
    WidthDrag { low: f64, seconds: f64 },
}

pub fn script() -> Vec<Op> {
    use Op::*;
    let mut ops = vec![
        Begin("open at the top"),
        Fill { max_s: 5.0 },
        Begin("_"),
        Jump(0.10),
        Fill { max_s: 3.0 },
        Begin("scroll 2 screens/s"),
        Scroll { screens_per_s: 2.0, seconds: 4.0 },
        Begin("_"),
        Jump(0.25),
        Fill { max_s: 3.0 },
        Begin("scroll 8 screens/s"),
        Scroll { screens_per_s: 8.0, seconds: 4.0 },
        Begin("_"),
        Jump(0.40),
        Fill { max_s: 3.0 },
        Begin("scroll 30 screens/s"),
        Scroll { screens_per_s: 30.0, seconds: 3.0 },
        Begin("stop after 30 screens/s"),
        Fill { max_s: 3.0 },
        Begin("_"),
        Jump(0.60),
        Fill { max_s: 3.0 },
        Begin("fling from 40 screens/s"),
        Fling { screens_per_s: 40.0, tau: 0.5, stop: 0.1 },
        Begin("stop after fling"),
        Fill { max_s: 3.0 },
        Begin("random jumps"),
    ];
    for _ in 0..12 {
        ops.push(JumpRandom);
        ops.push(Fill { max_s: 3.0 });
    }
    ops.push(Begin("zoom"));
    for tile in [96.0, 128.0, 220.0, 320.0, 160.0] {
        ops.push(Zoom(tile));
        ops.push(Fill { max_s: 3.0 });
    }
    ops.extend([
        Begin("resize width (layout only)"),
        WidthDrag { low: 0.55, seconds: 2.0 },
        Fill { max_s: 3.0 },
        Begin("scan tick, same items"),
        Redeliver { new_items: 0 },
        Fill { max_s: 2.0 },
        Begin("scan tick, 1,000 new items at the top"),
        Redeliver { new_items: 1000 },
        Fill { max_s: 2.0 },
        Begin("_"),
        SetMode(Mode::Strip),
        SetTile(80.0),
        Fill { max_s: 3.0 },
        Begin("filmstrip, 20 arrow steps/s"),
        Step { count: 100, interval_s: 0.05 },
        Fill { max_s: 2.0 },
        Begin("filmstrip size drag"),
        TileDrag { from: 60.0, to: 140.0, seconds: 2.0 },
        Fill { max_s: 3.0 },
    ]);
    ops
}

#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub interval_ms: f64,
    pub stats: FrameStats,
}

#[derive(Default)]
pub struct Phase {
    pub name: &'static str,
    pub samples: Vec<Sample>,
    pub fills_ms: Vec<f64>,
    pub unfilled: u32,
    pub notes: Vec<(String, f64)>,
    pub loader: LoaderStats,
    pub seconds: f64,
}

struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub struct Runner {
    ops: Vec<Op>,
    at: usize,
    op_started: Option<Instant>,
    start_scroll: f64,
    step_done: u32,
    step_index: u32,
    width0: f64,
    drift_max: f64,
    drift_anchor: Option<Anchor>,
    phase_started: Instant,
    phase_loader: LoaderStats,
    pub phases: Vec<Phase>,
    rng: Rng,
    pub done: bool,
}

impl Runner {
    pub fn new(ops: Vec<Op>) -> Runner {
        Runner {
            ops,
            at: 0,
            op_started: None,
            start_scroll: 0.0,
            step_done: 0,
            step_index: 0,
            width0: 0.0,
            drift_max: 0.0,
            drift_anchor: None,
            phase_started: Instant::now(),
            phase_loader: LoaderStats::default(),
            phases: Vec::new(),
            rng: Rng(7),
            done: false,
        }
    }

    fn phase(&mut self) -> &mut Phase {
        if self.phases.is_empty() {
            self.phases.push(Phase { name: "_", ..Default::default() });
        }
        self.phases.last_mut().unwrap()
    }

    fn close_phase(&mut self, grid: &Grid) {
        let loader = grid.loader_stats();
        let since = loader.since(&self.phase_loader);
        let seconds = self.phase_started.elapsed().as_secs_f64();
        if let Some(p) = self.phases.last_mut() {
            p.loader = since;
            p.seconds = seconds;
        }
        self.phase_loader = loader;
        self.phase_started = Instant::now();
    }

    /// Runs instantaneous operations and moves the scroll position for this
    /// frame. Call before `Grid::prepare`.
    pub fn before_frame(&mut self, grid: &mut Grid, items_template: &[Item], viewport: (f64, f64, f64)) {
        loop {
            if self.done {
                return;
            }
            let Some(op) = self.ops.get(self.at).copied() else {
                self.close_phase(grid);
                self.done = true;
                return;
            };
            let first = self.op_started.is_none();
            if first {
                self.op_started = Some(Instant::now());
                self.start_scroll = grid.scroll();
            }
            let t = self.op_started.unwrap().elapsed().as_secs_f64();
            let view = grid.viewport_len();
            match op {
                Op::Begin(name) => {
                    self.close_phase(grid);
                    self.phases.push(Phase { name, ..Default::default() });
                    self.advance();
                }
                Op::SetMode(mode) => {
                    grid.set_mode(mode);
                    self.advance();
                }
                Op::SetTile(tile) => {
                    grid.set_tile(tile);
                    self.advance();
                }
                Op::Jump(fraction) => {
                    grid.set_scroll(fraction * grid.max_scroll());
                    self.advance();
                }
                Op::JumpRandom => {
                    let f = 0.05 + 0.9 * self.rng.unit();
                    grid.set_scroll(f * grid.max_scroll());
                    self.advance();
                }
                Op::Zoom(tile) => {
                    let anchor = grid.anchor();
                    let started = Instant::now();
                    grid.set_tile(tile);
                    let ms = started.elapsed().as_secs_f64() * 1000.0;
                    let drift = anchor.and_then(|a| grid.drift(&a)).unwrap_or(f64::NAN);
                    let p = self.phase();
                    p.notes.push((format!("relayout to {tile} pt, ms"), ms));
                    p.notes.push((format!("middle item moved at {tile} pt, pt"), drift));
                    self.advance();
                }
                Op::Redeliver { new_items } => {
                    let mut items = Vec::with_capacity(grid.items().len() + new_items as usize);
                    let newest = grid.items().first().map(|i| (i.key, i.id)).unwrap_or((0, 0));
                    let max_id = grid.items().iter().map(|i| i.id).max().unwrap_or(0);
                    for n in (1..=new_items as i64).rev() {
                        let key = newest.0 + n * 5;
                        let template = items_template[(n as usize) % items_template.len()];
                        items.push(Item { id: max_id + n, key, day: key.div_euclid(86_400) as i32, aspect: template.aspect });
                    }
                    items.extend_from_slice(grid.items());
                    let anchor = grid.anchor();
                    let started = Instant::now();
                    grid.set_items(items);
                    let ms = started.elapsed().as_secs_f64() * 1000.0;
                    let drift = anchor.and_then(|a| grid.drift(&a)).unwrap_or(f64::NAN);
                    let count = grid.items().len() as f64;
                    let p = self.phase();
                    p.notes.push(("set_items (day runs + layout), ms".into(), ms));
                    p.notes.push(("middle item moved, pt".into(), drift));
                    p.notes.push(("items after".into(), count));
                    self.advance();
                }
                Op::Fill { .. } => return,
                Op::Scroll { screens_per_s, seconds } => {
                    if t >= seconds {
                        self.advance();
                        continue;
                    }
                    grid.set_scroll(self.start_scroll + screens_per_s * view * t);
                    return;
                }
                Op::Fling { screens_per_s, tau, stop } => {
                    let v = screens_per_s * (-t / tau).exp();
                    if v < stop {
                        self.advance();
                        continue;
                    }
                    let travelled = screens_per_s * tau * (1.0 - (-t / tau).exp());
                    grid.set_scroll(self.start_scroll + travelled * view);
                    return;
                }
                Op::Step { count, interval_s } => {
                    if first {
                        self.step_done = 0;
                        self.step_index = grid
                            .anchor()
                            .and_then(|a| grid_engine::layout::find(grid.items(), a.key, a.id))
                            .unwrap_or(0);
                    }
                    let due = (t / interval_s) as u32;
                    if self.step_done >= count {
                        self.advance();
                        continue;
                    }
                    if due > self.step_done {
                        self.step_done += 1;
                        self.step_index += 1;
                        let started = Instant::now();
                        grid.center_on(self.step_index);
                        let ms = started.elapsed().as_secs_f64() * 1000.0;
                        let p = self.phase();
                        if p.notes.is_empty() {
                            p.notes.push(("max ms to move the strip one item".into(), 0.0));
                        }
                        p.notes[0].1 = p.notes[0].1.max(ms);
                    }
                    return;
                }
                Op::TileDrag { from, to, seconds } => {
                    if first {
                        self.drift_anchor = grid.anchor();
                        self.drift_max = 0.0;
                    }
                    if t >= seconds {
                        let d = self.drift_max;
                        self.phase().notes.push(("largest move of the middle item, pt".into(), d));
                        self.advance();
                        continue;
                    }
                    let k = t / seconds;
                    grid.set_tile(from + (to - from) * k);
                    if let Some(d) = self.drift_anchor.and_then(|a| grid.drift(&a)) {
                        self.drift_max = self.drift_max.max(d);
                    }
                    return;
                }
                Op::WidthDrag { low, seconds } => {
                    if first {
                        self.width0 = viewport.0;
                        self.drift_anchor = grid.anchor();
                        self.drift_max = 0.0;
                    }
                    if t >= seconds {
                        grid.set_viewport(self.width0, viewport.1, viewport.2);
                        let d = self.drift_max;
                        self.phase().notes.push(("largest move of the middle item, pt".into(), d));
                        self.advance();
                        continue;
                    }
                    // Down to `low` and back, once.
                    let k = 1.0 - (1.0 - low) * (1.0 - (2.0 * t / seconds - 1.0).abs());
                    grid.set_viewport(self.width0 * k, viewport.1, viewport.2);
                    if let Some(d) = self.drift_anchor.and_then(|a| grid.drift(&a)) {
                        self.drift_max = self.drift_max.max(d);
                    }
                    return;
                }
            }
        }
    }

    /// Records the frame and finishes a `Fill` once nothing is missing.
    pub fn after_frame(&mut self, stats: FrameStats, interval_ms: f64, presented: Instant) {
        if self.done {
            return;
        }
        self.phase().samples.push(Sample { interval_ms, stats });
        if let Some(Op::Fill { max_s }) = self.ops.get(self.at).copied() {
            let started = self.op_started.unwrap_or(presented);
            let elapsed = presented.duration_since(started).as_secs_f64();
            if stats.missing == 0 {
                self.phase().fills_ms.push(elapsed * 1000.0);
                self.advance();
            } else if elapsed > max_s {
                self.phase().unfilled += 1;
                self.advance();
            }
        }
    }

    fn advance(&mut self) {
        self.at += 1;
        self.op_started = None;
    }
}

pub fn percentile(values: &mut [f64], p: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = ((values.len() - 1) as f64 * p).round() as usize;
    values[i]
}
