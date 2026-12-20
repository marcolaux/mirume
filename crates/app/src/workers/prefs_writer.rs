use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mirume_fsio::write::WriteGate;

use crate::logging;
use crate::prefs::UiPrefs;
use super::db_writer::panic_payload_message;

pub(crate) enum PrefsJob {
    Save(Box<UiPrefs>),
    Flush(std::sync::mpsc::Sender<()>),
}

/// Debounced asynchronous background writer for `ui-prefs.json` so periodic
/// 500 ms `fsync` writes never stall the main UI thread.
pub(crate) struct PrefsWriter {
    pub(crate) tx: std::sync::mpsc::Sender<PrefsJob>,
}

impl PrefsWriter {
    const DEBOUNCE: Duration = Duration::from_millis(250);

    pub(crate) fn save_catching(prefs: UiPrefs, path: Option<&Path>, gate: &WriteGate) {
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            prefs.save(path, gate);
        })) {
            let msg = panic_payload_message(&payload);
            eprintln!("mirume: prefs writer panicked: {msg}");
            logging::error("prefs-writer", format!("save panicked: {msg}"));
        }
    }

    pub(crate) fn spawn(path: Option<PathBuf>, gate: Arc<WriteGate>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<PrefsJob>();
        let _ = std::thread::Builder::new().name("mirume-prefs-writer".into()).spawn(move || {
            let mut pending: Option<UiPrefs> = None;
            loop {
                let job = match pending.is_some() {
                    false => match rx.recv() {
                        Ok(j) => Some(j),
                        Err(_) => break,
                    },
                    true => match rx.recv_timeout(Self::DEBOUNCE) {
                        Ok(j) => Some(j),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            if let Some(p) = pending.take() {
                                Self::save_catching(p, path.as_deref(), &gate);
                            }
                            break;
                        }
                    },
                };
                match job {
                    Some(PrefsJob::Save(p)) => {
                        pending = Some(*p);
                    }
                    Some(PrefsJob::Flush(done)) => {
                        if let Some(p) = pending.take() {
                            Self::save_catching(p, path.as_deref(), &gate);
                        }
                        let _ = done.send(());
                    }
                    None => {
                        if let Some(p) = pending.take() {
                            Self::save_catching(p, path.as_deref(), &gate);
                        }
                    }
                }
            }
        });
        Self { tx }
    }

    pub(crate) fn submit(&self, prefs: UiPrefs) {
        if let Err(e) = self.tx.send(PrefsJob::Save(Box::new(prefs))) {
            eprintln!("mirume: prefs writer channel closed: {e}");
            logging::error("prefs-writer", format!("failed to queue prefs save: {e}"));
        }
    }

    pub(crate) fn flush(&self, timeout: Duration) -> bool {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        if self.tx.send(PrefsJob::Flush(done_tx)).is_err() {
            return true;
        }
        done_rx.recv_timeout(timeout).is_ok()
    }
}

