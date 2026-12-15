//! Viewport-driven Pass C thumbnail generation.
//!
//! Unlike bulk `generate_into_store`, [`ViewportThumbService`] only reads and
//! thumbnails files currently demanded by the active grid/filmstrip viewport
//! (plus a tight look-ahead window). Whenever the user scrolls or switches
//! scope:
//!
//! 1. Unstarted jobs from the previous viewport are immediately cancelled and
//!    purged from their [`mirume_ingest::VolumeQueue`] without opening any
//!    source file.
//! 2. In-flight jobs whose file scrolled off-screen abort cooperatively via
//!    [`CancelToken`] between chunked reads and before decode/resize/encode.
//! 3. Newly visible tiles are immediately submitted at `priority::VISIBLE`
//!    (preempting any background Pass B metadata scan on the shared
//!    [`Scheduler`]), followed by tight look-ahead at `priority::AHEAD`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::thread::JoinHandle;

use mirume_fsio::{SourceFs, Volume};
use mirume_ingest::{CancelToken, Scheduler, VolumeQueue};

use crate::decode::{DecoderScratch, MediaError};
use crate::pipeline::{ThumbJob, ThumbOptions};
use crate::store::{KnownThumbnail, ThumbnailRecord, ThumbnailStore};

/// Scheduling priority for thumbnails currently visible in the viewport.
pub const PRIORITY_VISIBLE: u8 = mirume_ingest::priority::VISIBLE;
/// Scheduling priority for thumbnails in the tight look-ahead buffer.
pub const PRIORITY_AHEAD: u8 = mirume_ingest::priority::AHEAD;

/// One viewport-demanded thumbnail request, ordered by urgency.
#[derive(Clone, Debug)]
pub struct ViewportThumbRequest {
    pub job: ThumbJob,
    /// Library `root.key`, used to cache volume probing off the UI thread.
    pub root_key: i64,
    /// Root folder path used to probe the backing [`Volume`].
    pub root_path: PathBuf,
    /// Scheduling priority (`priority::VISIBLE` for on-screen tiles, `priority::AHEAD` for look-ahead).
    pub priority: u8,
}

/// Summary of one newly generated thumbnail committed to `thumbs.sqlite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeneratedThumb {
    pub file_id: i64,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
}

/// Live progress for the current viewport generation burst.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewportThumbProgress {
    pub done: u64,
    pub total: u64,
}

/// Incremental notification delivered after each micro-batch commits to `thumbs.sqlite`
/// (or when viewport progress transitions to idle).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewportThumbUpdate {
    pub generated: Vec<GeneratedThumb>,
    pub progress: Option<ViewportThumbProgress>,
}

#[derive(Default)]
struct Control {
    stop: bool,
    demand: Option<Vec<ViewportThumbRequest>>,
    clear_cache: bool,
    clear_failed: bool,
    refresh_known: bool,
    wake_seq: u64,
}

struct Wake {
    ctrl: Mutex<Control>,
    cv: Condvar,
    busy: AtomicBool,
}

impl Wake {
    fn new() -> Self {
        Self { ctrl: Mutex::new(Control::default()), cv: Condvar::new(), busy: AtomicBool::new(false) }
    }

    fn notify(&self) {
        let mut c = lock(&self.ctrl);
        c.wake_seq = c.wake_seq.wrapping_add(1);
        self.cv.notify_one();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn same_date(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs() < 1e-6,
        _ => false,
    }
}

enum WorkerMsg {
    Done {
        job_id: u64,
        key: i64,
        size: u64,
        modified: Option<f64>,
        result: Result<ThumbnailRecord, bool /* cancelled */>,
    },
    Dropped {
        job_id: u64,
    },
}

struct InFlightGuard {
    job_id: u64,
    active_count: Arc<AtomicUsize>,
    sent_done: bool,
    tx: mpsc::Sender<WorkerMsg>,
    wake: Arc<Wake>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.active_count.fetch_sub(1, Ordering::AcqRel);
        if !self.sent_done {
            let _ = self.tx.send(WorkerMsg::Dropped { job_id: self.job_id });
        }
        self.wake.notify();
    }
}

struct RunningJob {
    key: i64,
    volume_id: String,
    token: CancelToken,
}

/// External preview-override callback returning pre-rendered JPEG/WebP/PNG bytes for a job.
pub type PreviewOverrideFn = Arc<dyn Fn(&ThumbJob) -> Option<Vec<u8>> + Send + Sync>;

/// Diagnostic callback invoked when a non-cancelled thumbnail job fails.
pub type ThumbErrorFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Optional hooks attached to [`ViewportThumbService`] for fast external preview
/// sources (e.g. Immich NAS/HTTP previews) and diagnostic error logging.
#[derive(Default)]
pub struct ViewportThumbHooks {
    /// Returns pre-rendered preview bytes (JPEG/WebP/PNG) for `job` if an
    /// external source can satisfy it faster than decoding the original file
    /// (or when the original is remote/offline).
    pub preview_override: Option<PreviewOverrideFn>,
    /// Invoked whenever a non-cancelled thumbnail decode or preview transcode fails.
    pub on_error: Option<ThumbErrorFn>,
}

/// Strictly viewport-driven background thumbnail generator backed by the
/// shared per-volume [`Scheduler`].
pub struct ViewportThumbService {
    wake: Arc<Wake>,
    thread: Option<JoinHandle<()>>,
}

impl ViewportThumbService {
    /// Spawns the lightweight coordinator thread. Never blocks the caller on
    /// SQLite or filesystem I/O.
    pub fn spawn(
        fs: Arc<dyn SourceFs>,
        scheduler: Arc<Scheduler>,
        store: Arc<ThumbnailStore>,
        options: ThumbOptions,
        on_update: impl Fn(ViewportThumbUpdate) + Send + Sync + 'static,
    ) -> Self {
        Self::spawn_with_hooks(fs, scheduler, store, options, ViewportThumbHooks::default(), on_update)
    }

    /// Like [`Self::spawn`], attaching optional preview-override and error hooks.
    pub fn spawn_with_hooks(
        fs: Arc<dyn SourceFs>,
        scheduler: Arc<Scheduler>,
        store: Arc<ThumbnailStore>,
        options: ThumbOptions,
        hooks: ViewportThumbHooks,
        on_update: impl Fn(ViewportThumbUpdate) + Send + Sync + 'static,
    ) -> Self {
        let wake = Arc::new(Wake::new());
        let wake_bg = Arc::clone(&wake);
        let on_update: Arc<dyn Fn(ViewportThumbUpdate) + Send + Sync> = Arc::new(on_update);
        let thread = std::thread::Builder::new()
            .name("mirume-thumb-pass-c".into())
            .spawn(move || coordinator_loop(wake_bg, fs, scheduler, store, options, hooks, on_update))
            .ok();
        Self { wake, thread }
    }

    /// Replaces the current viewport + look-ahead demand list (ordered highest
    /// priority first). Immediately cancels and drops work for scrolled-away
    /// items and starts generating from the new viewport.
    pub fn set_demand(&self, requests: Vec<ViewportThumbRequest>) {
        let mut c = lock(&self.wake.ctrl);
        c.demand = Some(requests);
        c.wake_seq = c.wake_seq.wrapping_add(1);
        self.wake.cv.notify_one();
    }

    /// Cancels all in-flight jobs, clears the cached validity and failure sets
    /// (called after `ThumbnailStore::clear()`), and regenerates the current
    /// viewport.
    pub fn clear_cache(&self) {
        let mut c = lock(&self.wake.ctrl);
        c.clear_cache = true;
        c.wake_seq = c.wake_seq.wrapping_add(1);
        self.wake.cv.notify_one();
    }

    /// Forgets previous decode/I/O failures (e.g. after a rescan or relink) so
    /// currently visible items are retried.
    pub fn clear_failed(&self) {
        let mut c = lock(&self.wake.ctrl);
        c.clear_failed = true;
        c.wake_seq = c.wake_seq.wrapping_add(1);
        self.wake.cv.notify_one();
    }

    /// Reloads the known-cached validity table from `thumbs.sqlite` (e.g. after
    /// an explicit bulk thumbnail command).
    pub fn refresh_known(&self) {
        let mut c = lock(&self.wake.ctrl);
        c.refresh_known = true;
        c.wake_seq = c.wake_seq.wrapping_add(1);
        self.wake.cv.notify_one();
    }

    /// Returns `true` while any demanded viewport thumbnail is pending or in flight.
    pub fn is_busy(&self) -> bool {
        self.wake.busy.load(Ordering::Acquire)
    }
}

impl Drop for ViewportThumbService {
    fn drop(&mut self) {
        {
            let mut c = lock(&self.wake.ctrl);
            c.stop = true;
            c.wake_seq = c.wake_seq.wrapping_add(1);
            self.wake.cv.notify_one();
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

fn coordinator_loop(
    wake: Arc<Wake>,
    fs: Arc<dyn SourceFs>,
    scheduler: Arc<Scheduler>,
    store: Arc<ThumbnailStore>,
    options: ThumbOptions,
    hooks: ViewportThumbHooks,
    on_update: Arc<dyn Fn(ViewportThumbUpdate) + Send + Sync>,
) {
    let mut known: HashMap<i64, KnownThumbnail> = match store.known() {
        Ok(k) => k,
        Err(e) => {
            if let Some(cb) = hooks.on_error.as_ref() {
                cb(&format!("thumbs.sqlite known() failed: {e}"));
            }
            HashMap::new()
        }
    };
    let mut failed: HashMap<i64, (u64, Option<f64>)> = HashMap::new();
    let mut volume_cache: HashMap<i64, Volume> = HashMap::new();
    let mut active_counts: HashMap<String, Arc<AtomicUsize>> = HashMap::new();
    let mut queues: HashMap<String, Arc<VolumeQueue>> = HashMap::new();

    let mut current_demand: Vec<ViewportThumbRequest> = Vec::new();
    let mut running_by_id: HashMap<u64, RunningJob> = HashMap::new();
    let mut running_by_key: HashMap<i64, u64> = HashMap::new();
    let mut next_job_id: u64 = 1;

    let mut burst_done: u64 = 0;
    let mut burst_total: u64 = 0;
    let mut last_reported_progress: Option<ViewportThumbProgress> = None;

    let (done_tx, done_rx) = mpsc::channel::<WorkerMsg>();
    let scratch_pool: Arc<Mutex<Vec<DecoderScratch>>> = Arc::new(Mutex::new(Vec::new()));
    let max_edge = options.max_edge.max(1);
    let quality = options.quality.clamp(1, 100);

    let mut seen_seq = 0u64;

    loop {
        let (stop, new_demand, clear_cache, clear_failed, refresh_known) = {
            let mut c = lock(&wake.ctrl);
            while !c.stop && c.wake_seq == seen_seq {
                c = wake.cv.wait(c).unwrap_or_else(|e| e.into_inner());
            }
            seen_seq = c.wake_seq;
            let stop = c.stop;
            let new_demand = c.demand.take();
            let clear_cache = std::mem::take(&mut c.clear_cache);
            let clear_failed = std::mem::take(&mut c.clear_failed);
            let refresh_known = std::mem::take(&mut c.refresh_known);
            (stop, new_demand, clear_cache, clear_failed, refresh_known)
        };

        if stop {
            let mut affected_vols = HashSet::new();
            for job in running_by_id.values() {
                job.token.cancel();
                affected_vols.insert(job.volume_id.clone());
            }
            for vid in affected_vols {
                if let Some(q) = queues.get(&vid) {
                    q.purge_cancelled();
                }
            }
            wake.busy.store(false, Ordering::Release);
            return;
        }

        // 1. Drain completed and dropped worker messages.
        let mut ready_records: Vec<ThumbnailRecord> = Vec::new();
        while let Ok(msg) = done_rx.try_recv() {
            match msg {
                WorkerMsg::Done { job_id, key, size, modified, result } => {
                    if let Some(r) = running_by_id.remove(&job_id)
                        && running_by_key.get(&r.key) == Some(&job_id)
                    {
                        running_by_key.remove(&r.key);
                    }
                    match result {
                        Ok(rec) => {
                            ready_records.push(rec);
                        }
                        Err(cancelled) => {
                            if !cancelled {
                                failed.insert(key, (size, modified));
                            }
                        }
                    }
                }
                WorkerMsg::Dropped { job_id } => {
                    if let Some(r) = running_by_id.remove(&job_id)
                        && running_by_key.get(&r.key) == Some(&job_id)
                    {
                        running_by_key.remove(&r.key);
                    }
                }
            }
        }

        // Commit any finished thumbnails immediately in one WAL transaction.
        let mut generated_batch: Vec<GeneratedThumb> = Vec::new();
        if !ready_records.is_empty() && !clear_cache {
            match store.put_batch(&ready_records) {
                Ok(()) => {
                    for rec in &ready_records {
                        known.insert(
                            rec.file_id,
                            KnownThumbnail {
                                source_size: Some(rec.source_size),
                                source_modified: rec.source_modified,
                            },
                        );
                        failed.remove(&rec.file_id);
                        generated_batch.push(GeneratedThumb {
                            file_id: rec.file_id,
                            width: rec.width,
                            height: rec.height,
                            bytes: rec.data.len(),
                        });
                    }
                    burst_done = burst_done.saturating_add(generated_batch.len() as u64);
                }
                Err(e) => {
                    if let Some(cb) = hooks.on_error.as_ref() {
                        cb(&format!(
                            "thumbs.sqlite put_batch failed for {} records: {e}",
                            ready_records.len()
                        ));
                    }
                    // Mark failed so the coordinator never spin-loops retrying an unwritable store.
                    for rec in &ready_records {
                        failed.insert(rec.file_id, (rec.source_size, rec.source_modified));
                    }
                }
            }
        }

        // 2. Apply cache/failure resets.
        if clear_cache {
            let mut affected_vols = HashSet::new();
            for job in running_by_id.values() {
                job.token.cancel();
                affected_vols.insert(job.volume_id.clone());
            }
            running_by_key.clear();
            for vid in affected_vols {
                if let Some(q) = queues.get(&vid) {
                    q.purge_cancelled();
                }
            }
            known.clear();
            failed.clear();
            burst_done = 0;
            burst_total = 0;
        } else {
            if clear_failed {
                failed.clear();
            }
            if refresh_known {
                known = store.known().unwrap_or_default();
            }
        }

        // 3. Apply new viewport demand & immediately cancel scrolled-away work.
        let mut demand_changed = false;
        if let Some(next_demand) = new_demand {
            let wanted_keys: HashSet<i64> = next_demand.iter().map(|r| r.job.key).collect();
            let mut affected_vols: HashSet<String> = HashSet::new();
            let mut cancelled_keys: Vec<i64> = Vec::new();
            for (&key, &job_id) in &running_by_key {
                if !wanted_keys.contains(&key)
                    && let Some(job) = running_by_id.get(&job_id)
                {
                    job.token.cancel();
                    affected_vols.insert(job.volume_id.clone());
                    cancelled_keys.push(key);
                }
            }
            for key in cancelled_keys {
                running_by_key.remove(&key);
            }
            if !affected_vols.is_empty() {
                for vid in affected_vols {
                    if let Some(q) = queues.get(&vid) {
                        q.purge_cancelled();
                    }
                }
                // Reap any `Dropped` messages posted synchronously by `purge_cancelled`.
                while let Ok(msg) = done_rx.try_recv() {
                    if let WorkerMsg::Dropped { job_id } = msg {
                        if let Some(r) = running_by_id.remove(&job_id)
                            && running_by_key.get(&r.key) == Some(&job_id)
                        {
                            running_by_key.remove(&r.key);
                        }
                    } else if let WorkerMsg::Done { job_id, key, size, modified, result } = msg {
                        if let Some(r) = running_by_id.remove(&job_id)
                            && running_by_key.get(&r.key) == Some(&job_id)
                        {
                            running_by_key.remove(&r.key);
                        }
                        match result {
                            Ok(rec) => match store.put_batch(std::slice::from_ref(&rec)) {
                                Ok(()) => {
                                    known.insert(
                                        rec.file_id,
                                        KnownThumbnail {
                                            source_size: Some(rec.source_size),
                                            source_modified: rec.source_modified,
                                        },
                                    );
                                    failed.remove(&rec.file_id);
                                    generated_batch.push(GeneratedThumb {
                                        file_id: rec.file_id,
                                        width: rec.width,
                                        height: rec.height,
                                        bytes: rec.data.len(),
                                    });
                                }
                                Err(e) => {
                                    if let Some(cb) = hooks.on_error.as_ref() {
                                        cb(&format!("thumbs.sqlite put_batch failed key={}: {e}", rec.file_id));
                                    }
                                    failed.insert(rec.file_id, (rec.source_size, rec.source_modified));
                                }
                            },
                            Err(false) => {
                                failed.insert(key, (size, modified));
                            }
                            Err(true) => {}
                        }
                    }
                }
            }
            current_demand = next_demand;
            demand_changed = true;
        }

        // 4. Count remaining pending items and dispatch up to each volume's read budget.
        let mut remaining_needed = 0u64;
        for req in &current_demand {
            let key = req.job.key;
            if known.get(&key).is_some_and(|k| k.matches(req.job.size, req.job.modified)) {
                continue;
            }
            if failed
                .get(&key)
                .is_some_and(|&(sz, m)| sz == req.job.size && same_date(m, req.job.modified))
            {
                continue;
            }
            remaining_needed += 1;

            if running_by_key.contains_key(&key) {
                continue;
            }

            let vol = volume_cache.entry(req.root_key).or_insert_with(|| {
                if req.root_key < 0 {
                    Volume {
                        id: format!("remote:{}", req.root_key),
                        mount_point: PathBuf::new(),
                        is_local: false,
                        fs_type: "remote".into(),
                    }
                } else {
                    mirume_fsio::probe(&req.root_path)
                        .or_else(|_| {
                            req.job
                                .path
                                .parent()
                                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
                                .and_then(mirume_fsio::probe)
                        })
                        .unwrap_or_else(|_| Volume {
                            id: format!("root:{}", req.root_key),
                            mount_point: req.root_path.clone(),
                            is_local: true,
                            fs_type: String::new(),
                        })
                }
            });
            let vol_id = vol.id.clone();
            let queue = Arc::clone(queues.entry(vol_id.clone()).or_insert_with(|| scheduler.queue(vol)));
            let active = Arc::clone(
                active_counts.entry(vol_id.clone()).or_insert_with(|| Arc::new(AtomicUsize::new(0))),
            );
            if active.load(Ordering::Acquire) >= queue.budget {
                continue;
            }

            active.fetch_add(1, Ordering::AcqRel);
            let job_id = next_job_id;
            next_job_id = next_job_id.wrapping_add(1);
            let token = CancelToken::new();
            running_by_id.insert(
                job_id,
                RunningJob { key, volume_id: vol_id, token: token.clone() },
            );
            running_by_key.insert(key, job_id);

            let job = req.job.clone();
            let is_remote_only = req.root_key < 0;
            let fs = Arc::clone(&fs);
            let pool = Arc::clone(&scratch_pool);
            let tx = done_tx.clone();
            let wake_job = Arc::clone(&wake);
            let token_job = token.clone();
            let prio = req.priority;
            let preview_override = hooks.preview_override.clone();
            let on_error = hooks.on_error.clone();

            let mut guard = InFlightGuard {
                job_id,
                active_count: active,
                sent_done: false,
                tx: tx.clone(),
                wake: wake_job,
            };
            queue.submit(prio, Some(token), move || {
                let guard = &mut guard;
                if token_job.is_cancelled() {
                    return;
                }
                let mut scratch = lock(&pool).pop().unwrap_or_default();
                let mut res: Option<Result<crate::decode::EncodedThumbnail, MediaError>> = None;
                if let Some(hook) = preview_override.as_ref()
                    && let Some(bytes) = hook(&job)
                {
                    if token_job.is_cancelled() {
                        lock(&pool).push(scratch);
                        return;
                    }
                    match scratch.thumbnail_from_encoded_bytes(&bytes, max_edge, quality) {
                        Ok(t) => res = Some(Ok(t)),
                        Err(e) => {
                            if let Some(cb) = on_error.as_ref() {
                                cb(&format!(
                                    "preview transcode failed key={} path={} bytes={}: {e}",
                                    job.key,
                                    job.path.display(),
                                    bytes.len()
                                ));
                            }
                        }
                    }
                }
                let res = match res {
                    Some(ok) => ok,
                    None if is_remote_only => Err(MediaError::NoPreview),
                    None => scratch.make_thumbnail_cancellable(
                        &*fs,
                        &job.path,
                        job.kind,
                        max_edge,
                        quality,
                        job.orientation,
                        Some(&token_job),
                    ),
                };
                lock(&pool).push(scratch);
                let result = match res {
                    Ok(t) => Ok(ThumbnailRecord {
                        file_id: job.key,
                        data: t.data,
                        width: t.width,
                        height: t.height,
                        source_size: job.size,
                        source_modified: job.modified,
                    }),
                    Err(MediaError::Cancelled) => Err(true),
                    Err(e) => {
                        if !token_job.is_cancelled()
                            && let Some(cb) = on_error.as_ref()
                        {
                            cb(&format!(
                                "thumb failed key={} kind={:?} remote={} path={}: {e}",
                                job.key,
                                job.kind,
                                is_remote_only,
                                job.path.display()
                            ));
                        }
                        Err(token_job.is_cancelled())
                    }
                };
                guard.sent_done = true;
                let _ = tx.send(WorkerMsg::Done {
                    job_id,
                    key: job.key,
                    size: job.size,
                    modified: job.modified,
                    result,
                });
            });
        }

        // 5. Compute viewport burst progress and notify listener when something changed.
        if demand_changed {
            burst_done = 0;
            burst_total = remaining_needed;
        } else if remaining_needed > 0 {
            burst_total = burst_total.max(burst_done.saturating_add(remaining_needed));
        }

        let is_busy = remaining_needed > 0 || !running_by_key.is_empty();
        wake.busy.store(is_busy, Ordering::Release);

        let progress = if remaining_needed == 0 {
            burst_done = 0;
            burst_total = 0;
            None
        } else {
            let total = burst_total.max(remaining_needed);
            Some(ViewportThumbProgress { done: burst_done.min(total), total })
        };

        if !generated_batch.is_empty() || progress != last_reported_progress {
            last_reported_progress = progress;
            on_update(ViewportThumbUpdate { generated: generated_batch, progress });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::DecodedImage;
    use mirume_core::MediaKind;
    use mirume_fsio::{Entry, LocalFs, SourceFile};
    use mirume_ingest::priority;
    use std::io;
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// `SourceFs` wrapper that counts opened paths and can optionally pause
    /// worker threads behind a gate so scroll cancellation can be tested
    /// deterministically.
    struct GatedCountingFs {
        opened: Mutex<Vec<PathBuf>>,
        gate: Option<Arc<(Mutex<bool>, Condvar)>>,
        first_entered: Arc<(Mutex<usize>, Condvar)>,
    }

    impl GatedCountingFs {
        fn new(gated: bool) -> Self {
            let gate = gated.then(|| Arc::new((Mutex::new(false), Condvar::new())));
            Self {
                opened: Mutex::new(Vec::new()),
                gate,
                first_entered: Arc::new((Mutex::new(0), Condvar::new())),
            }
        }

        fn wait_for_opens(&self, n: usize, timeout: Duration) -> bool {
            let (m, cv) = &*self.first_entered;
            let mut count = m.lock().unwrap();
            let deadline = Instant::now() + timeout;
            while *count < n {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let (next, res) = cv.wait_timeout(count, rem).unwrap();
                count = next;
                if res.timed_out() && *count < n {
                    return false;
                }
            }
            true
        }

        fn release_gate(&self) {
            if let Some(g) = &self.gate {
                let (m, cv) = &**g;
                *m.lock().unwrap() = true;
                cv.notify_all();
            }
        }

        fn opened_paths(&self) -> Vec<PathBuf> {
            self.opened.lock().unwrap().clone()
        }
    }

    impl SourceFs for GatedCountingFs {
        fn list_dir(&self, dir: &Path) -> io::Result<Vec<Entry>> {
            LocalFs.list_dir(dir)
        }

        fn open(&self, path: &Path) -> io::Result<SourceFile> {
            self.opened.lock().unwrap().push(path.to_path_buf());
            {
                let (m, cv) = &*self.first_entered;
                *m.lock().unwrap() += 1;
                cv.notify_all();
            }
            if let Some(g) = &self.gate {
                let (m, cv) = &**g;
                let mut open = m.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            }
            LocalFs.open(path)
        }
    }

    fn write_jpeg(path: &Path, w: u32, h: u32, rgb: [u8; 3]) -> u64 {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        let jpg = DecoderScratch::new().encode_jpeg(&DecodedImage { width: w, height: h, rgba }, 80).unwrap();
        std::fs::write(path, &jpg).unwrap();
        jpg.len() as u64
    }

    fn make_req(key: i64, root: &Path, path: PathBuf, size: u64, prio: u8) -> ViewportThumbRequest {
        ViewportThumbRequest {
            job: ThumbJob { key, path, kind: MediaKind::Image, size, modified: Some(100.0), orientation: None },
            root_key: 1,
            root_path: root.to_path_buf(),
            priority: prio,
        }
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while !pred() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    #[test]
    fn only_reads_and_thumbnails_demanded_viewport_items() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        let mut sizes = Vec::new();
        for i in 0..40 {
            let p = dir.path().join(format!("img_{i:03}.jpg"));
            let sz = write_jpeg(&p, 320, 240, [(i * 5) as u8, 120, 200]);
            paths.push(p);
            sizes.push(sz);
        }

        let fs = Arc::new(GatedCountingFs::new(false));
        let scheduler = Arc::new(Scheduler::new());
        let store = Arc::new(ThumbnailStore::open_in_memory().unwrap());
        let generated_ids = Arc::new(Mutex::new(Vec::<i64>::new()));
        let ids_cb = Arc::clone(&generated_ids);

        let svc = ViewportThumbService::spawn(
            Arc::clone(&fs) as Arc<dyn SourceFs>,
            scheduler,
            Arc::clone(&store),
            ThumbOptions::default(),
            move |upd| {
                let mut g = ids_cb.lock().unwrap();
                for t in upd.generated {
                    g.push(t.file_id);
                }
            },
        );

        // Demand only items 25..30 (scrolled to the middle of the folder).
        let demand: Vec<_> = (25..30)
            .map(|i| make_req(i as i64 + 1, dir.path(), paths[i].clone(), sizes[i], priority::VISIBLE))
            .collect();
        svc.set_demand(demand);

        assert!(wait_until(Duration::from_secs(5), || generated_ids.lock().unwrap().len() == 5 && !svc.is_busy()));

        let opened = fs.opened_paths();
        assert_eq!(opened.len(), 5, "must only open the 5 demanded viewport files, got {}", opened.len());
        for path in &paths[0..25] {
            assert!(!opened.contains(path), "must never read unvisited top file {}", path.display());
        }
        for path in &paths[30..40] {
            assert!(!opened.contains(path), "must never read unvisited bottom file {}", path.display());
        }
        for i in 25..30 {
            assert!(store.get(i as i64 + 1).unwrap().is_some());
        }
    }

    #[test]
    fn scrolling_away_cancels_old_viewport_and_starts_at_new_position() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        let mut sizes = Vec::new();
        for i in 0..100 {
            let p = dir.path().join(format!("p_{i:03}.jpg"));
            let sz = write_jpeg(&p, 200, 150, [100, (i * 2) as u8, 150]);
            paths.push(p);
            sizes.push(sz);
        }

        // Probe the volume to know how many workers will open files simultaneously.
        let vol = mirume_fsio::probe(dir.path()).unwrap();
        let budget = vol.read_budget();

        let fs = Arc::new(GatedCountingFs::new(true));
        let scheduler = Arc::new(Scheduler::new());
        let store = Arc::new(ThumbnailStore::open_in_memory().unwrap());
        let generated_ids = Arc::new(Mutex::new(HashSet::<i64>::new()));
        let ids_cb = Arc::clone(&generated_ids);

        let svc = ViewportThumbService::spawn(
            Arc::clone(&fs) as Arc<dyn SourceFs>,
            scheduler,
            Arc::clone(&store),
            ThumbOptions::default(),
            move |upd| {
                let mut g = ids_cb.lock().unwrap();
                for t in upd.generated {
                    g.insert(t.file_id);
                }
            },
        );

        // Initial viewport at top: 40 items (far more than `budget`).
        let top_demand: Vec<_> = (0..40)
            .map(|i| make_req(i as i64 + 1, dir.path(), paths[i].clone(), sizes[i], priority::VISIBLE))
            .collect();
        svc.set_demand(top_demand);

        // Wait until at least 1 worker enters `open` for the top viewport.
        assert!(fs.wait_for_opens(1, Duration::from_secs(5)));

        // Immediately scroll down to items 80..86!
        let bottom_demand: Vec<_> = (80..86)
            .map(|i| make_req(i as i64 + 1, dir.path(), paths[i].clone(), sizes[i], priority::VISIBLE))
            .collect();
        svc.set_demand(bottom_demand);

        // Give the coordinator a moment to cancel & purge, then unblock the gate.
        std::thread::sleep(Duration::from_millis(30));
        fs.release_gate();

        // All 6 items at the new scroll position (80..86) must complete.
        assert!(wait_until(Duration::from_secs(5), || {
            let g = generated_ids.lock().unwrap();
            (81..=86).all(|id| g.contains(&id)) && !svc.is_busy()
        }));

        // Verify we NEVER read the remaining unstarted top-viewport files.
        let opened = fs.opened_paths();
        let top_opened = (0..40).filter(|&i| opened.contains(&paths[i])).count();
        assert!(
            top_opened <= budget,
            "scrolling away must stop reading remaining old viewport files: opened {top_opened} of 40 (budget {budget})"
        );
        // And every item at the new scroll position was opened and stored.
        for (i, path) in paths.iter().enumerate().take(86).skip(80) {
            assert!(opened.contains(path), "new viewport item {i} must be opened");
            assert!(store.get(i as i64 + 1).unwrap().is_some());
        }
    }

    #[test]
    fn clear_cache_regenerates_only_current_viewport() {
        let dir = tempfile::tempdir().unwrap();
        let p0 = dir.path().join("a.jpg");
        let p1 = dir.path().join("b.jpg");
        let s0 = write_jpeg(&p0, 200, 200, [20, 40, 60]);
        let s1 = write_jpeg(&p1, 200, 200, [80, 100, 120]);

        let fs = Arc::new(GatedCountingFs::new(false));
        let scheduler = Arc::new(Scheduler::new());
        let store = Arc::new(ThumbnailStore::open_in_memory().unwrap());
        let updates = Arc::new(AtomicUsize::new(0));
        let u_cb = Arc::clone(&updates);

        let svc = ViewportThumbService::spawn(
            Arc::clone(&fs) as Arc<dyn SourceFs>,
            scheduler,
            Arc::clone(&store),
            ThumbOptions::default(),
            move |upd| {
                u_cb.fetch_add(upd.generated.len(), Ordering::AcqRel);
            },
        );

        svc.set_demand(vec![make_req(1, dir.path(), p0.clone(), s0, priority::VISIBLE)]);
        assert!(wait_until(Duration::from_secs(5), || updates.load(Ordering::Acquire) == 1 && !svc.is_busy()));
        assert!(store.get(1).unwrap().is_some());
        assert!(store.get(2).unwrap().is_none());

        // Clear cache and verify only the demanded item (1) regenerates.
        store.clear().unwrap();
        svc.clear_cache();
        assert!(wait_until(Duration::from_secs(5), || updates.load(Ordering::Acquire) == 2 && !svc.is_busy()));
        assert!(store.get(1).unwrap().is_some());
        assert!(store.get(2).unwrap().is_none());
        let _ = (p1, s1);
    }

    #[test]
    fn preview_override_hook_populates_remote_item_without_touching_fs() {
        let dir = tempfile::tempdir().unwrap();
        let sample = dir.path().join("sample.jpg");
        write_jpeg(&sample, 320, 200, [100, 180, 90]);
        let sample_bytes = std::fs::read(&sample).unwrap();

        let fs = Arc::new(GatedCountingFs::new(false));
        let scheduler = Arc::new(Scheduler::new());
        let store = Arc::new(ThumbnailStore::open_in_memory().unwrap());
        let updates = Arc::new(AtomicUsize::new(0));
        let u_cb = Arc::clone(&updates);

        let hooks = ViewportThumbHooks {
            preview_override: Some(Arc::new(move |job| {
                (job.key == -42).then(|| sample_bytes.clone())
            })),
            on_error: None,
        };
        let svc = ViewportThumbService::spawn_with_hooks(
            Arc::clone(&fs) as Arc<dyn SourceFs>,
            scheduler,
            Arc::clone(&store),
            ThumbOptions::default(),
            hooks,
            move |upd| {
                u_cb.fetch_add(upd.generated.len(), Ordering::AcqRel);
            },
        );

        let req = ViewportThumbRequest {
            job: ThumbJob {
                key: -42,
                path: PathBuf::from("/usr/src/app/upload/remote.jpg"),
                kind: MediaKind::Image,
                size: 0,
                modified: Some(1_700_000_000.0),
                orientation: None,
            },
            root_key: -100,
            root_path: PathBuf::from("/usr/src/app/upload"),
            priority: priority::VISIBLE,
        };
        svc.set_demand(vec![req]);
        assert!(wait_until(Duration::from_secs(5), || updates.load(Ordering::Acquire) == 1 && !svc.is_busy()));
        let stored = store.get(-42).unwrap().expect("remote preview cached in thumbs.sqlite");
        assert!(stored.starts_with(&[0xFF, 0xD8]));
        assert!(fs.opened_paths().is_empty(), "remote preview must never open local filesystem");
    }
}
