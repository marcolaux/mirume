use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use mirume_develop::EditRecipe;
use mirume_session::SessionHandles;

use crate::logging;

use super::db_writer::panic_payload_message;

pub(crate) enum XmpJob {
    WriteDevelop { path: PathBuf, recipe: Box<EditRecipe> },
    SyncTriage { file_key: i64, path: PathBuf },
    Flush(std::sync::mpsc::Sender<()>),
}

/// Single serialized worker thread for all `.xmp` sidecar writes (develop CRS +
/// triage ratings/labels/tags). Coalesces back-to-back writes targeting the same
/// file so two threads can never race on read-merge-write of the same `.xmp`
/// sidecar, and runs completely lock-free via [`SessionHandles`].
#[derive(Clone)]
pub(crate) struct XmpWriterWorker {
    pub(crate) tx: std::sync::mpsc::Sender<XmpJob>,
}

impl XmpWriterWorker {
    pub(crate) fn spawn(handles: SessionHandles) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<XmpJob>();
        let _ = std::thread::Builder::new().name("mirume-xmp-writer".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                    if batch.len() >= 256 {
                        break;
                    }
                }
                // Coalesce duplicate pending develop/triage writes per path (latest wins)
                // while preserving Flush barriers at the end of the batch.
                let mut develop_order: Vec<PathBuf> = Vec::new();
                let mut develop_latest: HashMap<PathBuf, EditRecipe> = HashMap::new();
                let mut triage_order: Vec<(i64, PathBuf)> = Vec::new();
                let mut triage_seen: HashSet<(i64, PathBuf)> = HashSet::new();
                let mut flushes: Vec<std::sync::mpsc::Sender<()>> = Vec::new();

                for job in batch {
                    match job {
                        XmpJob::WriteDevelop { path, recipe } => {
                            if !develop_latest.contains_key(&path) {
                                develop_order.push(path.clone());
                            }
                            develop_latest.insert(path, *recipe);
                        }
                        XmpJob::SyncTriage { file_key, path } => {
                            let key = (file_key, path.clone());
                            if triage_seen.insert(key.clone()) {
                                triage_order.push(key);
                            }
                        }
                        XmpJob::Flush(done) => flushes.push(done),
                    }
                }

                for path in develop_order {
                    if let Some(recipe) = develop_latest.remove(&path) {
                        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            handles.write_develop_xmp_sidecar(&path, &recipe)
                        })) {
                            Ok(Ok(_)) => {}
                            Ok(Err(e)) => eprintln!("mirume: develop xmp sidecar: {e}"),
                            Err(payload) => {
                                let msg = panic_payload_message(&payload);
                                eprintln!("mirume: develop xmp writer panicked for {}: {msg}", path.display());
                                logging::error(
                                    "xmp-writer",
                                    format!("develop xmp write panicked for {}: {msg}", path.display()),
                                );
                            }
                        }
                    }
                }
                for (file_key, path) in triage_order {
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        handles.sync_item_xmp(file_key, &path, true)
                    })) {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => eprintln!("mirume: triage xmp sidecar {}: {e}", path.display()),
                        Err(payload) => {
                            let msg = panic_payload_message(&payload);
                            eprintln!("mirume: triage xmp writer panicked for {}: {msg}", path.display());
                            logging::error(
                                "xmp-writer",
                                format!("triage xmp write panicked for {}: {msg}", path.display()),
                            );
                        }
                    }
                }
                for done in flushes {
                    let _ = done.send(());
                }
            }
        });
        Self { tx }
    }

    pub(crate) fn write_develop(&self, path: PathBuf, recipe: EditRecipe) {
        if let Err(e) = self.tx.send(XmpJob::WriteDevelop { path: path.clone(), recipe: Box::new(recipe) }) {
            eprintln!("mirume: xmp writer channel closed for {}: {e}", path.display());
            logging::error("xmp-writer", format!("failed to queue develop xmp for {}: {e}", path.display()));
        }
    }

    pub(crate) fn sync_triage(&self, file_key: i64, path: PathBuf) {
        if let Err(e) = self.tx.send(XmpJob::SyncTriage { file_key, path: path.clone() }) {
            eprintln!("mirume: xmp writer channel closed for {}: {e}", path.display());
            logging::error("xmp-writer", format!("failed to queue triage xmp for {}: {e}", path.display()));
        }
    }

    pub(crate) fn flush(&self, timeout: Duration) -> bool {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        if self.tx.send(XmpJob::Flush(done_tx)).is_err() {
            return true;
        }
        done_rx.recv_timeout(timeout).is_ok()
    }
}

