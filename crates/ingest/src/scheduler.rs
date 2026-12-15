//! One work queue per volume (the Swift `VolumeWorkQueue`, simplified).
//!
//! A volume gets a fixed number of reader threads, sized by whether it is
//! local or a NAS ([`mirume_fsio::Volume::read_budget`]). Jobs carry a
//! priority (what is on screen beats what is ahead beats the rest of the
//! scan) and an optional cancel token, checked before the job starts: work
//! the user scrolled past is dropped without touching the disk.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use mirume_fsio::Volume;

pub mod priority {
    pub const VIEWER: u8 = 200;
    pub const VISIBLE: u8 = 150;
    pub const AHEAD: u8 = 100;
    pub const SCAN: u8 = 50;
    pub const OPPORTUNISTIC: u8 = 0;
}

#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, AtomicOrdering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(AtomicOrdering::Relaxed)
    }
}

type Job = Box<dyn FnOnce() + Send>;

struct Queued {
    priority: u8,
    seq: u64,
    token: Option<CancelToken>,
    job: Job,
}

impl PartialEq for Queued {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}
impl Eq for Queued {}
impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Queued {
    /// Highest priority first; first in, first out within a priority.
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority.cmp(&other.priority).then_with(|| other.seq.cmp(&self.seq))
    }
}

#[derive(Default)]
struct State {
    heap: BinaryHeap<Queued>,
    seq: u64,
    running: usize,
    shutdown: bool,
}

struct Shared {
    state: Mutex<State>,
    work: Condvar,
    idle: Condvar,
}

/// The reader threads of one volume.
pub struct VolumeQueue {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    pub budget: usize,
}

impl VolumeQueue {
    pub fn new(budget: usize) -> Self {
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), work: Condvar::new(), idle: Condvar::new() });
        let budget = budget.max(1);
        let threads = (0..budget)
            .map(|i| {
                let shared = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name(format!("mirume-read-{i}"))
                    .spawn(move || run(&shared))
                    .unwrap_or_else(|e| panic!("cannot start a reader thread: {e}"))
            })
            .collect();
        Self { shared, threads, budget }
    }

    pub fn submit(&self, priority: u8, token: Option<CancelToken>, job: impl FnOnce() + Send + 'static) {
        let mut s = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        s.seq += 1;
        let seq = s.seq;
        s.heap.push(Queued { priority, seq, token, job: Box::new(job) });
        self.shared.work.notify_one();
    }

    /// Blocks until every submitted job has run or been dropped.
    pub fn wait_idle(&self) {
        let mut s = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while !s.heap.is_empty() || s.running > 0 {
            s = self.shared.idle.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn queued(&self) -> usize {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).heap.len()
    }

    /// Immediately removes every queued job whose [`CancelToken`] is cancelled,
    /// dropping their closures outside the queue lock so any RAII slot guards
    /// release without deadlocking. Returns the number of dropped jobs.
    pub fn purge_cancelled(&self) -> usize {
        let mut dropped = Vec::new();
        {
            let mut s = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.heap.is_empty() {
                return 0;
            }
            let old = std::mem::take(&mut s.heap);
            let mut kept = BinaryHeap::with_capacity(old.len());
            for q in old.into_vec() {
                if q.token.as_ref().is_some_and(CancelToken::is_cancelled) {
                    dropped.push(q);
                } else {
                    kept.push(q);
                }
            }
            s.heap = kept;
            if s.heap.is_empty() && s.running == 0 {
                self.shared.idle.notify_all();
            }
        }
        let n = dropped.len();
        drop(dropped);
        n
    }
}

impl Drop for VolumeQueue {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown = true;
        self.shared.work.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn run(shared: &Shared) {
    loop {
        let job = {
            let mut s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if s.shutdown {
                    return;
                }
                if let Some(q) = s.heap.pop() {
                    if q.token.as_ref().is_some_and(CancelToken::is_cancelled) {
                        if s.heap.is_empty() && s.running == 0 {
                            shared.idle.notify_all();
                        }
                        continue;
                    }
                    s.running += 1;
                    break q.job;
                }
                s = shared.work.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        };
        // A panicking job must not take the reader thread with it.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        let mut s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        s.running -= 1;
        if s.heap.is_empty() && s.running == 0 {
            shared.idle.notify_all();
        }
    }
}

/// One [`VolumeQueue`] per volume id, made on first use.
#[derive(Default)]
pub struct Scheduler {
    queues: Mutex<HashMap<String, Arc<VolumeQueue>>>,
}

impl Scheduler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn queue(&self, volume: &Volume) -> Arc<VolumeQueue> {
        let mut q = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(q.entry(volume.id.clone()).or_insert_with(|| Arc::new(VolumeQueue::new(volume.read_budget()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn priority_order_and_cancel() {
        // One thread, blocked by a first job until everything is queued.
        let q = VolumeQueue::new(1);
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        q.submit(priority::SCAN, None, move || {
            let _ = started_tx.send(());
            let _ = gate_rx.recv();
        });
        started_rx.recv().unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let cancelled = CancelToken::new();
        for (p, name, token) in [
            (priority::SCAN, "scan1", None),
            (priority::VISIBLE, "visible", None),
            (priority::SCAN, "scan2", None),
            (priority::AHEAD, "dropped", Some(cancelled.clone())),
            (priority::VIEWER, "viewer", None),
        ] {
            let order = Arc::clone(&order);
            q.submit(p, token, move || order.lock().unwrap().push(name));
        }
        cancelled.cancel();
        gate_tx.send(()).unwrap();
        q.wait_idle();
        assert_eq!(*order.lock().unwrap(), ["viewer", "visible", "scan1", "scan2"]);
    }

    #[test]
    fn a_panicking_job_does_not_stop_the_queue() {
        let q = VolumeQueue::new(2);
        let hits = Arc::new(Mutex::new(0));
        q.submit(priority::SCAN, None, || panic!("boom"));
        for _ in 0..10 {
            let hits = Arc::clone(&hits);
            q.submit(priority::SCAN, None, move || *hits.lock().unwrap() += 1);
        }
        q.wait_idle();
        assert_eq!(*hits.lock().unwrap(), 10);
    }

    #[test]
    fn purge_cancelled_drops_queued_jobs_immediately() {
        use std::sync::atomic::AtomicUsize;

        struct DropCount(Arc<AtomicUsize>);
        impl Drop for DropCount {
            fn drop(&mut self) {
                self.0.fetch_add(1, AtomicOrdering::AcqRel);
            }
        }

        let q = VolumeQueue::new(1);
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        q.submit(priority::SCAN, None, move || {
            let _ = started_tx.send(());
            let _ = gate_rx.recv();
        });
        started_rx.recv().unwrap();

        let dropped = Arc::new(AtomicUsize::new(0));
        let ran = Arc::new(Mutex::new(Vec::new()));
        let cancel = CancelToken::new();

        for i in 0..4 {
            let guard = DropCount(Arc::clone(&dropped));
            let ran = Arc::clone(&ran);
            q.submit(priority::VISIBLE, Some(cancel.clone()), move || {
                let _g = guard;
                ran.lock().unwrap().push(i);
            });
        }
        let ran_keep = Arc::clone(&ran);
        q.submit(priority::AHEAD, None, move || ran_keep.lock().unwrap().push(99));

        cancel.cancel();
        assert_eq!(q.purge_cancelled(), 4);
        assert_eq!(dropped.load(AtomicOrdering::Acquire), 4, "cancelled closures must drop immediately");
        assert_eq!(q.queued(), 1);

        gate_tx.send(()).unwrap();
        q.wait_idle();
        assert_eq!(*ran.lock().unwrap(), [99]);
    }
}
