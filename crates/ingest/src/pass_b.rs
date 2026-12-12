//! Pass B over many files: each read runs on its volume's queue, results come
//! back to the caller in batches.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use mirume_core::MediaKind;
use mirume_fsio::SourceFs;

use mirume_core::FileMetadata as Metadata;

use crate::meta;
use crate::scheduler::{CancelToken, VolumeQueue};

#[derive(Clone, Debug)]
pub struct Job {
    /// The caller's key for the file (the library's `file.key`).
    pub key: i64,
    pub path: PathBuf,
    pub kind: MediaKind,
}

#[derive(Clone, Debug)]
pub struct Done {
    pub key: i64,
    /// `None` when the file could not be read (gone, permissions, NAS error).
    pub meta: Option<Metadata>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PassBStats {
    pub files: u64,
    pub unreadable: u64,
    pub with_capture_date: u64,
    pub with_size: u64,
    pub bytes_read: u64,
    pub reads: u64,
}

/// Reads every job's metadata on `queue` at `priority`. The sink receives
/// batches on the calling thread as they finish.
pub fn run(
    fs: Arc<dyn SourceFs>,
    queue: &VolumeQueue,
    jobs: Vec<Job>,
    priority: u8,
    token: Option<CancelToken>,
    batch: usize,
    mut sink: impl FnMut(Vec<Done>),
) -> PassBStats {
    let (tx, rx) = mpsc::channel::<(Done, meta::ReadCost)>();
    // One reusable buffer per reader thread would need thread-locals; a small
    // pool keeps 256 KiB buffers from being allocated per file.
    let buffers: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    for job in jobs {
        let tx = tx.clone();
        let fs = Arc::clone(&fs);
        let buffers = Arc::clone(&buffers);
        queue.submit(priority, token.clone(), move || {
            let mut buf = buffers.lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap_or_default();
            let result = fs.open(&job.path).and_then(|mut f| meta::extract(&mut f, job.kind, &mut buf));
            buffers.lock().unwrap_or_else(|e| e.into_inner()).push(buf);
            let (meta, cost) = match result {
                Ok((m, c)) => (Some(m), c),
                Err(_) => (None, meta::ReadCost::default()),
            };
            let _ = tx.send((Done { key: job.key, meta }, cost));
        });
    }
    drop(tx);
    let mut stats = PassBStats::default();
    let mut out = Vec::with_capacity(batch);
    // Ends when every job has run or been cancelled (each drops its sender).
    for (done, cost) in rx {
        stats.files += 1;
        stats.bytes_read += cost.bytes;
        stats.reads += u64::from(cost.reads);
        match &done.meta {
            None => stats.unreadable += 1,
            Some(m) => {
                stats.with_capture_date += u64::from(m.capture_date.is_some());
                stats.with_size += u64::from(m.pixel_width.is_some());
            }
        }
        out.push(done);
        if out.len() >= batch.max(1) {
            sink(std::mem::take(&mut out));
        }
    }
    if !out.is_empty() {
        sink(out);
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use mirume_fsio::LocalFs;

    #[test]
    fn reads_many_and_counts_failures() {
        let dir = tempfile::tempdir().unwrap();
        let mut jobs = Vec::new();
        for i in 0..50 {
            let p = dir.path().join(format!("{i}.jpg"));
            std::fs::write(&p, fixtures::jpeg_with_exif("2020:02:02 02:02:02", None, "X", "Y", 300, 200, 1)).unwrap();
            jobs.push(Job { key: i, path: p, kind: MediaKind::Image });
        }
        jobs.push(Job { key: 99, path: dir.path().join("gone.jpg"), kind: MediaKind::Image });
        let q = VolumeQueue::new(4);
        let mut got = Vec::new();
        let stats = run(Arc::new(LocalFs), &q, jobs, crate::priority::SCAN, None, 8, |b| got.extend(b));
        assert_eq!(stats.files, 51);
        assert_eq!(stats.unreadable, 1);
        assert_eq!(stats.with_capture_date, 50);
        assert_eq!(got.len(), 51);
        assert!(got.iter().any(|d| d.key == 99 && d.meta.is_none()));
    }
}
