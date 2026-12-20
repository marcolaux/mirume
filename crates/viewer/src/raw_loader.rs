//! Asynchronous single-active-item RAW unpacker for progressive full-res
//! upgrade in `ViewerRenderer`.
//!
//! Displays the embedded preview immediately (M1) while unpacking the active
//! RAW file in the background via a persistent sandboxed `mirume-raw-worker`
//! process (reading strictly through read-only [`SourceFs`]). Stepping to a
//! new photo supersedes any pending unpack before it starts.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mirume_core::MediaKind;
use mirume_fsio::SourceFs;
use mirume_raw::{HighlightGuide, RawFrame, RawWorker};

use crate::loader::lock;
use crate::model::{RenditionKey, ViewerItem};

/// Default settle debounce before kicking off a heavy RAW decode during rapid
/// stepping/scrubbing. The first open (or stepping after the previous image has
/// already settled for at least this duration) starts immediately with 0 ms delay.
pub const DEFAULT_RAW_DEBOUNCE: Duration = Duration::from_millis(150);

/// Unpacked RAW sensor frame paired with its background-computed [`HighlightGuide`]
/// so the 120 Hz render thread never scans 24–100 MP sensor buffers synchronously.
pub struct LoadedRaw {
    pub frame: Arc<RawFrame>,
    pub highlight_guide: HighlightGuide,
}

/// Supplies an unpacked [`RawFrame`] for a RAW [`ViewerItem`].
pub trait RawProvider: Send + Sync {
    fn unpack(&self, item: &ViewerItem) -> Option<RawFrame>;
}

/// Default provider: reads RAW bytes strictly through read-only [`SourceFs`]
/// and unpacks them inside a persistent, sandboxed `mirume-raw-worker` child
/// process (or falls back gracefully if the worker binary is unavailable).
pub struct SandboxedRawProvider {
    fs: Arc<dyn SourceFs>,
    worker: Mutex<Option<RawWorker>>,
    worker_exe: Option<PathBuf>,
}

impl SandboxedRawProvider {
    pub fn new(fs: Arc<dyn SourceFs>) -> Self {
        let worker_exe = RawWorker::default_sibling()
            .ok()
            .and_then(|_| {
                let exe = std::env::current_exe().ok()?;
                let name = if cfg!(windows) { "mirume-raw-worker.exe" } else { "mirume-raw-worker" };
                let path = exe.with_file_name(name);
                path.exists().then_some(path)
            });
        Self { fs, worker: Mutex::new(None), worker_exe }
    }

    pub fn with_worker_exe(fs: Arc<dyn SourceFs>, worker_exe: PathBuf) -> Self {
        Self { fs, worker: Mutex::new(None), worker_exe: Some(worker_exe) }
    }
}

impl RawProvider for SandboxedRawProvider {
    fn unpack(&self, item: &ViewerItem) -> Option<RawFrame> {
        if item.kind != MediaKind::Raw {
            return None;
        }
        let exe = self.worker_exe.as_ref()?;
        let mut guard = lock(&self.worker);
        let worker = guard.get_or_insert_with(|| RawWorker::new(exe.clone()));
        match worker.unpack_file(&*self.fs, &item.path) {
            Ok(frame) => Some(frame),
            Err(e) => {
                // Log error kind only (never file or folder names).
                eprintln!("mirume: raw unpack failed: {e}");
                None
            }
        }
    }
}

struct State {
    wanted: Option<ViewerItem>,
    last_requested_key: Option<RenditionKey>,
    last_change_at: Option<Instant>,
    debounce_until: Option<Instant>,
    in_flight: Option<RenditionKey>,
    failed: HashSet<RenditionKey>,
    cache: HashMap<RenditionKey, Arc<LoadedRaw>>,
}

struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    stop: AtomicBool,
    settled: AtomicU64,
    debounce: Duration,
}

/// Background single-thread RAW unpacker with a 2-frame RAM cache, settle
/// debounce for rapid scrubbing, stale-request skipping, and background
/// [`HighlightGuide::analyse`] computation.
pub struct RawLoader {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl RawLoader {
    pub fn new(provider: Arc<dyn RawProvider>) -> Self {
        Self::with_debounce(provider, DEFAULT_RAW_DEBOUNCE)
    }

    pub fn with_debounce(provider: Arc<dyn RawProvider>, debounce: Duration) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                wanted: None,
                last_requested_key: None,
                last_change_at: None,
                debounce_until: None,
                in_flight: None,
                failed: HashSet::new(),
                cache: HashMap::new(),
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            settled: AtomicU64::new(0),
            debounce,
        });
        let s = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("mirume-raw-upgrade".into())
            .spawn(move || run_worker(s, provider))
            .ok();
        Self { shared, thread }
    }

    /// Requests a full RAW unpack for `item` (cancelling any queued older request).
    ///
    /// Repeated calls for the same active rendition are a no-op (they do not
    /// reset the debounce timer). Transitions after the previous item has been
    /// settled for at least `debounce` start immediately; rapid stepping within
    /// `debounce` waits for `debounce` to elapse before starting a heavy decode.
    pub fn set_active(&self, item: Option<&ViewerItem>) {
        let mut st = lock(&self.shared.state);
        match item {
            Some(it) if it.kind == MediaKind::Raw => {
                let rkey = it.rendition_key();
                if st.last_requested_key == Some(rkey) {
                    return;
                }
                let now = Instant::now();
                let rapid = !self.shared.debounce.is_zero()
                    && st
                        .last_change_at
                        .is_some_and(|t| now.saturating_duration_since(t) < self.shared.debounce);
                st.last_requested_key = Some(rkey);
                st.last_change_at = Some(now);

                if st.cache.contains_key(&rkey)
                    || st.in_flight == Some(rkey)
                    || st.failed.contains(&rkey)
                {
                    st.wanted = None;
                    st.debounce_until = None;
                } else {
                    st.wanted = Some(it.clone());
                    st.debounce_until = rapid.then_some(now + self.shared.debounce);
                    drop(st);
                    self.shared.ready.notify_one();
                }
            }
            _ => {
                if st.last_requested_key.is_some() || st.wanted.is_some() {
                    st.last_requested_key = None;
                    st.last_change_at = Some(Instant::now());
                    st.wanted = None;
                    st.debounce_until = None;
                    drop(st);
                    self.shared.ready.notify_one();
                }
            }
        }
    }

    pub fn take_or_get_loaded_rendition(&self, key: RenditionKey) -> Option<Arc<LoadedRaw>> {
        lock(&self.shared.state).cache.get(&key).cloned()
    }

    pub fn take_or_get_rendition(&self, key: RenditionKey) -> Option<Arc<RawFrame>> {
        lock(&self.shared.state).cache.get(&key).map(|l| Arc::clone(&l.frame))
    }

    pub fn take_or_get(&self, id: i64) -> Option<Arc<RawFrame>> {
        lock(&self.shared.state)
            .cache
            .iter()
            .find(|(k, _)| k.id == id)
            .map(|(_, loaded)| Arc::clone(&loaded.frame))
    }

    pub fn is_pending_rendition(&self, key: RenditionKey) -> bool {
        let st = lock(&self.shared.state);
        st.in_flight == Some(key) || st.wanted.as_ref().is_some_and(|w| w.rendition_key() == key)
    }

    pub fn is_pending(&self, id: i64) -> bool {
        let st = lock(&self.shared.state);
        st.in_flight.is_some_and(|k| k.id == id) || st.wanted.as_ref().is_some_and(|w| w.id == id)
    }

    pub fn is_failed_rendition(&self, key: RenditionKey) -> bool {
        lock(&self.shared.state).failed.contains(&key)
    }

    pub fn clear_failed(&self) {
        lock(&self.shared.state).failed.clear();
    }

    /// Evicts all cached decoded RAW frames, clears previous failures, and resets
    /// active/debounce tracking so subsequent requests unpack fresh from disk.
    pub fn clear_all(&self) {
        let mut st = lock(&self.shared.state);
        st.cache.clear();
        st.failed.clear();
        st.wanted = None;
        st.debounce_until = None;
        st.last_requested_key = None;
        st.last_change_at = None;
        self.shared.settled.fetch_add(1, Ordering::AcqRel);
    }

    pub fn settled_count(&self) -> u64 {
        self.shared.settled.load(Ordering::Acquire)
    }
}

impl Drop for RawLoader {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.ready.notify_all();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

fn run_worker(shared: Arc<Shared>, provider: Arc<dyn RawProvider>) {
    loop {
        let (item, rkey) = {
            let mut st = lock(&shared.state);
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    st.in_flight = None;
                    return;
                }
                if st.wanted.is_some() {
                    if let Some(deadline) = st.debounce_until {
                        let now = Instant::now();
                        if now < deadline {
                            let (new_st, _) = shared
                                .ready
                                .wait_timeout(st, deadline.saturating_duration_since(now))
                                .unwrap_or_else(|e| e.into_inner());
                            st = new_st;
                            continue;
                        }
                    }
                    let next = st.wanted.take().expect("wanted checked");
                    st.debounce_until = None;
                    let rkey = next.rendition_key();
                    if st.last_requested_key != Some(rkey)
                        || st.cache.contains_key(&rkey)
                        || st.failed.contains(&rkey)
                    {
                        continue;
                    }
                    st.in_flight = Some(rkey);
                    break (next, rkey);
                }
                st = shared.ready.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };

        let unpacked = provider.unpack(&item);

        // Stale-request guard before running 24–100 MP HighlightGuide::analyse:
        // only discard if the user no longer wants `rkey` (so A -> B -> A while A
        // is decoding still finishes and delivers A).
        {
            let mut st = lock(&shared.state);
            if shared.stop.load(Ordering::Acquire) || st.last_requested_key != Some(rkey) {
                st.in_flight = None;
                continue;
            }
        }

        let loaded = unpacked.map(|frame| {
            let highlight_guide = HighlightGuide::analyse(&frame, frame.meta.as_shot_wb);
            Arc::new(LoadedRaw { frame: Arc::new(frame), highlight_guide })
        });

        let mut st = lock(&shared.state);
        st.in_flight = None;
        if shared.stop.load(Ordering::Acquire) || st.last_requested_key != Some(rkey) {
            continue;
        }
        match loaded {
            Some(loaded_raw) => {
                // Keep at most 2 unpacked RAW sensor frames in RAM (~100 MB cap),
                // evicting only one non-active entry instead of wiping the entire cache.
                if st.cache.len() >= 2 && !st.cache.contains_key(&rkey) {
                    let wanted_key = st.wanted.as_ref().map(|w| w.rendition_key());
                    let evict_key = st
                        .cache
                        .keys()
                        .copied()
                        .find(|&k| Some(k) != wanted_key && k != rkey)
                        .or_else(|| st.cache.keys().next().copied());
                    if let Some(ek) = evict_key {
                        st.cache.remove(&ek);
                    }
                }
                st.cache.insert(rkey, loaded_raw);
            }
            None => {
                st.failed.insert(rkey);
            }
        }
        drop(st);
        shared.settled.fetch_add(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_raw::color::Mat3;
    use mirume_raw::{CfaPattern, RawMeta};

    struct CountingRawProvider {
        calls: Arc<AtomicU64>,
        unpacked_ids: Arc<Mutex<Vec<i64>>>,
    }

    impl RawProvider for CountingRawProvider {
        fn unpack(&self, item: &ViewerItem) -> Option<RawFrame> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            self.unpacked_ids.lock().unwrap().push(item.id);
            Some(RawFrame {
                meta: RawMeta {
                    width: 16,
                    height: 16,
                    active_rect: [0, 0, 16, 16],
                    cfa: CfaPattern::RGGB,
                    black_level: [0.0; 4],
                    white_level: [16384.0; 4],
                    as_shot_wb: [1.0, 1.0, 1.0],
                    cam_to_srgb: Mat3::IDENTITY.to_f32(),
                    baseline_exposure_ev: 0.0,
                    orientation: 1,
                    make: "Test".into(),
                    model: "Debounce".into(),
                    as_shot_kelvin: None,
                    as_shot_tint: None,
                    dng_warp: None,
                    dng_vignette: None,
                    profile_tone_curve: None,
                },
                pixels: vec![8192u16; 16 * 16],
            })
        }
    }

    #[test]
    fn raw_loader_debounces_rapid_scrubbing_and_precomputes_highlight_guide() {
        let calls = Arc::new(AtomicU64::new(0));
        let unpacked_ids = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(CountingRawProvider {
            calls: Arc::clone(&calls),
            unpacked_ids: Arc::clone(&unpacked_ids),
        });
        let loader = RawLoader::with_debounce(provider, Duration::from_millis(80));
        let mk = |id: i64| ViewerItem {
            id,
            path: PathBuf::from(format!("{id}.dng")),
            kind: MediaKind::Raw,
            orientation: Some(1),
        };
        let items: Vec<_> = (1..=5).map(mk).collect();

        // First active item starts immediately (0 ms delay) because previous state was settled.
        let t0 = Instant::now();
        loader.set_active(Some(&items[0]));
        let deadline = Instant::now() + Duration::from_secs(2);
        while loader.take_or_get_loaded_rendition(items[0].rendition_key()).is_none()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(t0.elapsed() < Duration::from_millis(60), "first settled RAW should not wait for debounce");
        let loaded0 = loader.take_or_get_loaded_rendition(items[0].rendition_key()).unwrap();
        assert_eq!(loaded0.highlight_guide.clip, [1.0, 1.0, 1.0]);

        // Rapid scrub 2 -> 3 -> 4 -> 5 within a few ms: intermediate items 2, 3, 4 must be skipped!
        for it in &items[1..5] {
            loader.set_active(Some(it));
            std::thread::sleep(Duration::from_millis(5));
        }
        // Repeated set_active for the same settled target must NOT keep deferring it.
        for _ in 0..4 {
            loader.set_active(Some(&items[4]));
            std::thread::sleep(Duration::from_millis(5));
        }
        let deadline2 = Instant::now() + Duration::from_secs(2);
        while loader.take_or_get_loaded_rendition(items[4].rendition_key()).is_none()
            && Instant::now() < deadline2
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        let ids = unpacked_ids.lock().unwrap().clone();
        assert!(ids.contains(&1) && ids.contains(&5), "expected items 1 and 5 unpacked: {ids:?}");
        assert!(
            !ids.contains(&2) && !ids.contains(&3) && !ids.contains(&4),
            "rapidly scrubbed items 2/3/4 must be skipped by debounce: {ids:?}"
        );
    }

    #[test]
    fn raw_loader_aba_while_decoding_still_delivers_frame_a() {
        struct GatedRawProvider {
            started_a: (Mutex<bool>, Condvar),
            release_a: (Mutex<bool>, Condvar),
            unpacked_ids: Mutex<Vec<i64>>,
        }

        impl RawProvider for GatedRawProvider {
            fn unpack(&self, item: &ViewerItem) -> Option<RawFrame> {
                self.unpacked_ids.lock().unwrap().push(item.id);
                if item.id == 1 {
                    {
                        let mut s = self.started_a.0.lock().unwrap();
                        *s = true;
                        self.started_a.1.notify_all();
                    }
                    let mut rel = self.release_a.0.lock().unwrap();
                    while !*rel {
                        rel = self.release_a.1.wait(rel).unwrap();
                    }
                }
                Some(RawFrame {
                    meta: RawMeta {
                        width: 16,
                        height: 16,
                        active_rect: [0, 0, 16, 16],
                        cfa: CfaPattern::RGGB,
                        black_level: [0.0; 4],
                        white_level: [16384.0; 4],
                        as_shot_wb: [1.0, 1.0, 1.0],
                        cam_to_srgb: Mat3::IDENTITY.to_f32(),
                        baseline_exposure_ev: 0.0,
                        orientation: 1,
                        make: "Test".into(),
                        model: "ABA".into(),
                        as_shot_kelvin: None,
                        as_shot_tint: None,
                        dng_warp: None,
                        dng_vignette: None,
                        profile_tone_curve: None,
                    },
                    pixels: vec![8192u16; 16 * 16],
                })
            }
        }

        let provider = Arc::new(GatedRawProvider {
            started_a: (Mutex::new(false), Condvar::new()),
            release_a: (Mutex::new(false), Condvar::new()),
            unpacked_ids: Mutex::new(Vec::new()),
        });
        let loader = RawLoader::with_debounce(Arc::clone(&provider) as Arc<dyn RawProvider>, Duration::ZERO);
        let item_a = ViewerItem {
            id: 1,
            path: PathBuf::from("a.dng"),
            kind: MediaKind::Raw,
            orientation: Some(1),
        };
        let item_b = ViewerItem {
            id: 2,
            path: PathBuf::from("b.dng"),
            kind: MediaKind::Raw,
            orientation: Some(1),
        };

        // 1. Start decoding A and wait until the worker is actively inside provider.unpack(A).
        loader.set_active(Some(&item_a));
        {
            let mut s = provider.started_a.0.lock().unwrap();
            while !*s {
                s = provider.started_a.1.wait(s).unwrap();
            }
        }
        assert!(loader.is_pending_rendition(item_a.rendition_key()));

        // 2. While A is decoding, step A -> B -> A (and repeat set_active(A) like the render loop).
        loader.set_active(Some(&item_b));
        loader.set_active(Some(&item_a));
        loader.set_active(Some(&item_a));

        // 3. Unblock A's unpack and verify A's full RAW frame is delivered (never stuck on preview).
        {
            let mut rel = provider.release_a.0.lock().unwrap();
            *rel = true;
            provider.release_a.1.notify_all();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while loader.take_or_get_loaded_rendition(item_a.rendition_key()).is_none()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            loader.take_or_get_loaded_rendition(item_a.rendition_key()).is_some(),
            "A -> B -> A while decoding must still deliver frame A"
        );
        assert!(!loader.is_pending_rendition(item_a.rendition_key()));
        assert_eq!(loader.settled_count(), 1);
        assert_eq!(*provider.unpacked_ids.lock().unwrap(), vec![1]);
    }
}
