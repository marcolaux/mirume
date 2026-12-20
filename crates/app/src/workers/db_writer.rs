use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mirume_db::Library;
use winit::event_loop::EventLoopProxy;

use crate::events::UserEvent;
use crate::logging;
use super::snapshot_worker::unix_millis;

pub(crate) const OWN_WRITE_TABLES: [&str; 4] = ["rating", "file_bin", "virtual_copy", "file_edit"];

/// How long after our own write the DB watcher treats an own-tables-only batch as ours.
pub(crate) const OWN_WRITE_WINDOW_MS: u64 = 3_000;

/// When the UI thread last wrote culling or edit state ([`unix_millis`]); read by the DB watcher.
pub(crate) static OWN_WRITE_AT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn mark_own_write() {
    OWN_WRITE_AT.store(unix_millis(), Ordering::Release);
}

/// Pause in typing after which the search field refilters the grid.
pub(crate) const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// Delay after the last culling keypress or edit commit before the library is reloaded from
/// SQLite once (smart album memberships, counts and edit badges follow). Coalesces a burst.
pub(crate) const OWN_WRITE_RELOAD_DELAY: Duration = Duration::from_millis(1_200);

pub(crate) type DbJob = Box<dyn FnOnce(&Library) + Send>;

pub(crate) fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.as_str()
    } else {
        "unknown panic payload"
    }
}

/// One background thread that runs library writes in submission order, so the UI thread never
/// waits on SQLite and later writes (and reload barriers) never overtake earlier ones.
#[derive(Clone)]
pub(crate) struct DbWriter {
    pub(crate) tx: std::sync::mpsc::Sender<DbJob>,
    pending: Arc<AtomicUsize>,
}

impl DbWriter {
    pub(crate) fn spawn(library: Arc<Library>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<DbJob>();
        let pending = Arc::new(AtomicUsize::new(0));
        let pending_bg = Arc::clone(&pending);
        let _ = std::thread::Builder::new().name("mirume-db-writer".into()).spawn(move || {
            while let Ok(job) = rx.recv() {
                let lib_ref = &*library;
                if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    job(lib_ref);
                })) {
                    let msg = panic_payload_message(&payload);
                    eprintln!("mirume: db writer job panicked: {msg}");
                    logging::error("db-writer", format!("job panicked: {msg}"));
                }
                pending_bg.fetch_sub(1, Ordering::AcqRel);
            }
        });
        Self { tx, pending }
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire) > 0
    }

    /// Blocks until every job queued so far has run, or `timeout` passes. Used at quit.
    pub(crate) fn flush(&self, timeout: Duration) -> bool {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        self.pending.fetch_add(1, Ordering::AcqRel);
        if self.tx.send(Box::new(move |_| {
            let _ = done_tx.send(());
        })).is_err()
        {
            self.pending.fetch_sub(1, Ordering::AcqRel);
            return true;
        }
        done_rx.recv_timeout(timeout).is_ok()
    }

    /// Queues `job`; if the writer thread is gone, runs it here so no write is lost.
    pub(crate) fn submit(&self, library: &Library, job: impl FnOnce(&Library) + Send + 'static) {
        self.pending.fetch_add(1, Ordering::AcqRel);
        if let Err(std::sync::mpsc::SendError(job)) = self.tx.send(Box::new(job)) {
            self.pending.fetch_sub(1, Ordering::AcqRel);
            eprintln!("mirume: db writer channel closed; running write synchronously");
            logging::error("db-writer", "writer channel closed; running write synchronously");
            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                job(library);
            })) {
                let msg = panic_payload_message(&payload);
                eprintln!("mirume: synchronous db write panicked: {msg}");
                logging::error("db-writer", format!("synchronous write panicked: {msg}"));
            }
        }
    }
}


/// Forwards post-commit DB batches to the event loop, coalescing bursts with
/// backpressure (`pending`) so slow refreshes never pile up in the main event
/// queue, and suppressing mid-sync `immich_*` churn while `immich_sync_in_flight`
/// is active or chunked root deletions are running (`removing_roots_count > 0`).
pub(crate) fn spawn_db_watcher(
    library: &Library,
    proxy: EventLoopProxy<UserEvent>,
    pending: Arc<AtomicBool>,
    immich_sync_in_flight: Arc<AtomicBool>,
    removing_roots_count: Arc<AtomicUsize>,
) {
    let rx = library.subscribe_tables();
    let _ = std::thread::Builder::new().name("mirume-db-watch".into()).spawn(move || {
        while let Ok(first) = rx.recv() {
            let mut non_immich_touched = first.tables.iter().any(|t| !t.starts_with("immich_"));
            let mut only_own = first.tables.iter().all(|t| OWN_WRITE_TABLES.contains(&t.as_str()));
            let deadline = Instant::now() + Duration::from_millis(180);
            while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(rem) {
                    Ok(batch) => {
                        if !non_immich_touched && batch.tables.iter().any(|t| !t.starts_with("immich_")) {
                            non_immich_touched = true;
                        }
                        only_own &= batch.tables.iter().all(|t| OWN_WRITE_TABLES.contains(&t.as_str()));
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            if removing_roots_count.load(Ordering::Acquire) > 0 {
                continue;
            }
            if !non_immich_touched && immich_sync_in_flight.load(Ordering::Acquire) {
                continue;
            }
            // Our own culling and edit writes are patched into memory already; the app reloads
            // once after the burst (`OWN_WRITE_RELOAD_DELAY`) instead of after every write.
            let own_recent =
                unix_millis().saturating_sub(OWN_WRITE_AT.load(Ordering::Acquire)) < OWN_WRITE_WINDOW_MS;
            if only_own && own_recent {
                if proxy.send_event(UserEvent::OwnWritesCommitted).is_err() {
                    return;
                }
                continue;
            }
            if !pending.swap(true, Ordering::AcqRel) && proxy.send_event(UserEvent::DbChanged).is_err() {
                return;
            }
        }
    });
}
