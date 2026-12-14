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

use mirume_core::MediaKind;
use mirume_fsio::SourceFs;
use mirume_raw::{RawFrame, RawWorker};

use crate::loader::lock;
use crate::model::{RenditionKey, ViewerItem};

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
    in_flight: Option<RenditionKey>,
    failed: HashSet<RenditionKey>,
    cache: HashMap<RenditionKey, Arc<RawFrame>>,
}

struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    stop: AtomicBool,
    settled: AtomicU64,
}

/// Background single-thread RAW unpacker with a 2-frame RAM cache.
pub struct RawLoader {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl RawLoader {
    pub fn new(provider: Arc<dyn RawProvider>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                wanted: None,
                in_flight: None,
                failed: HashSet::new(),
                cache: HashMap::new(),
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            settled: AtomicU64::new(0),
        });
        let s = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("mirume-raw-upgrade".into())
            .spawn(move || run_worker(s, provider))
            .ok();
        Self { shared, thread }
    }

    /// Requests a full RAW unpack for `item` (cancelling any queued older request).
    pub fn set_active(&self, item: Option<&ViewerItem>) {
        let mut st = lock(&self.shared.state);
        match item {
            Some(it) if it.kind == MediaKind::Raw => {
                let rkey = it.rendition_key();
                if st.cache.contains_key(&rkey)
                    || st.in_flight == Some(rkey)
                    || st.failed.contains(&rkey)
                {
                    st.wanted = None;
                } else {
                    st.wanted = Some(it.clone());
                    drop(st);
                    self.shared.ready.notify_one();
                }
            }
            _ => {
                st.wanted = None;
            }
        }
    }

    pub fn take_or_get_rendition(&self, key: RenditionKey) -> Option<Arc<RawFrame>> {
        lock(&self.shared.state).cache.get(&key).cloned()
    }

    pub fn take_or_get(&self, id: i64) -> Option<Arc<RawFrame>> {
        lock(&self.shared.state)
            .cache
            .iter()
            .find(|(k, _)| k.id == id)
            .map(|(_, frame)| Arc::clone(frame))
    }

    pub fn is_pending_rendition(&self, key: RenditionKey) -> bool {
        let st = lock(&self.shared.state);
        st.in_flight == Some(key) || st.wanted.as_ref().is_some_and(|w| w.rendition_key() == key)
    }

    pub fn is_pending(&self, id: i64) -> bool {
        let st = lock(&self.shared.state);
        st.in_flight.is_some_and(|k| k.id == id) || st.wanted.as_ref().is_some_and(|w| w.id == id)
    }

    pub fn clear_failed(&self) {
        lock(&self.shared.state).failed.clear();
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
                    return;
                }
                if let Some(next) = st.wanted.take() {
                    let rkey = next.rendition_key();
                    if st.cache.contains_key(&rkey) || st.failed.contains(&rkey) {
                        continue;
                    }
                    st.in_flight = Some(rkey);
                    break (next, rkey);
                }
                st = shared.ready.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };

        let unpacked = provider.unpack(&item);

        let mut st = lock(&shared.state);
        st.in_flight = None;
        match unpacked {
            Some(frame) => {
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
                st.cache.insert(rkey, Arc::new(frame));
            }
            None => {
                st.failed.insert(rkey);
            }
        }
        drop(st);
        shared.settled.fetch_add(1, Ordering::AcqRel);
    }
}
