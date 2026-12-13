//! Scheduled thumbnail generation over a volume's [`VolumeQueue`].
//!
//! Mirrors `mirume_ingest::pass_b`: jobs run on the per-volume queue at the
//! caller's priority (with optional [`CancelToken`]), reuse per-worker
//! [`DecoderScratch`] instances, and stream completed thumbnails in batches
//! into a [`ThumbnailStore`] (or custom sink).

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use mirume_core::MediaKind;
use mirume_fsio::SourceFs;
use mirume_ingest::{CancelToken, VolumeQueue};

use crate::decode::{DecoderScratch, GRID_JPEG_QUALITY, GRID_MAX_EDGE};
use crate::preview::ReadCost;
use crate::store::{StoreResult, ThumbnailRecord, ThumbnailStore};

#[derive(Clone, Debug)]
pub struct ThumbJob {
    /// The library's `file.key` (also `thumbnail.file_id`).
    pub key: i64,
    pub path: PathBuf,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<f64>,
    /// EXIF orientation from Pass B when already known (`1..=8`).
    pub orientation: Option<u16>,
}

#[derive(Clone, Copy, Debug)]
pub struct ThumbOptions {
    pub max_edge: u32,
    pub quality: u8,
    pub batch: usize,
}

impl Default for ThumbOptions {
    fn default() -> Self {
        Self { max_edge: GRID_MAX_EDGE, quality: GRID_JPEG_QUALITY, batch: 64 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThumbStats {
    pub requested: u64,
    pub generated: u64,
    pub skipped: u64,
    pub failed: u64,
    pub bytes_read: u64,
    pub reads: u64,
}

/// Runs thumbnail generation on `queue` at `priority`. Completed
/// [`ThumbnailRecord`] batches are delivered to `sink` on the calling thread.
pub fn run(
    fs: Arc<dyn SourceFs>,
    queue: &VolumeQueue,
    jobs: Vec<ThumbJob>,
    priority: u8,
    token: Option<CancelToken>,
    options: ThumbOptions,
    mut sink: impl FnMut(Vec<ThumbnailRecord>),
) -> ThumbStats {
    let mut stats = ThumbStats { requested: jobs.len() as u64, ..ThumbStats::default() };
    if jobs.is_empty() {
        return stats;
    }

    let (tx, rx) = mpsc::channel::<(Option<ThumbnailRecord>, ReadCost)>();
    let pool: Arc<Mutex<Vec<DecoderScratch>>> = Arc::new(Mutex::new(Vec::new()));
    let max_edge = options.max_edge.max(1);
    let quality = options.quality.clamp(1, 100);

    for job in jobs {
        let tx = tx.clone();
        let fs = Arc::clone(&fs);
        let pool = Arc::clone(&pool);
        queue.submit(priority, token.clone(), move || {
            let mut scratch = pool.lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap_or_default();
            let res = scratch.make_thumbnail(&*fs, &job.path, job.kind, max_edge, quality, job.orientation);
            pool.lock().unwrap_or_else(|e| e.into_inner()).push(scratch);
            let msg = match res {
                Ok(t) => (
                    Some(ThumbnailRecord {
                        file_id: job.key,
                        data: t.data,
                        width: t.width,
                        height: t.height,
                        source_size: job.size,
                        source_modified: job.modified,
                    }),
                    t.read_cost,
                ),
                Err(_) => (None, ReadCost::default()),
            };
            let _ = tx.send(msg);
        });
    }
    drop(tx);

    let batch_size = options.batch.max(1);
    let mut batch = Vec::with_capacity(batch_size);
    for (rec, cost) in rx {
        stats.bytes_read += cost.bytes;
        stats.reads += u64::from(cost.reads);
        match rec {
            Some(r) => {
                stats.generated += 1;
                batch.push(r);
                if batch.len() >= batch_size {
                    sink(std::mem::take(&mut batch));
                }
            }
            None => stats.failed += 1,
        }
    }
    if !batch.is_empty() {
        sink(batch);
    }
    stats
}

/// Generates thumbnails for every job not already up-to-date in `store`,
/// writing each completed batch into `store`.
pub fn generate_into_store(
    fs: Arc<dyn SourceFs>,
    queue: &VolumeQueue,
    store: &ThumbnailStore,
    jobs: Vec<ThumbJob>,
    priority: u8,
    token: Option<CancelToken>,
    options: ThumbOptions,
) -> StoreResult<ThumbStats> {
    generate_into_store_with_progress(fs, queue, store, jobs, priority, token, options, |_, _| {})
}

/// Like [`generate_into_store`], invoking `on_batch(done_so_far, total_pending)`
/// right after each batch commits to `store` so a live grid can refresh newly
/// available thumbnails immediately.
#[allow(clippy::too_many_arguments)]
pub fn generate_into_store_with_progress(
    fs: Arc<dyn SourceFs>,
    queue: &VolumeQueue,
    store: &ThumbnailStore,
    jobs: Vec<ThumbJob>,
    priority: u8,
    token: Option<CancelToken>,
    options: ThumbOptions,
    mut on_batch: impl FnMut(u64, u64),
) -> StoreResult<ThumbStats> {
    let known = store.known()?;
    let mut pending = Vec::with_capacity(jobs.len());
    let mut skipped = 0u64;
    for job in jobs {
        if known.get(&job.key).is_some_and(|k| k.matches(job.size, job.modified)) {
            skipped += 1;
        } else {
            pending.push(job);
        }
    }
    let total_pending = pending.len() as u64;
    let mut done_so_far = 0u64;
    let mut write_err: Option<crate::StoreError> = None;
    let mut stats = run(fs, queue, pending, priority, token, options, |batch| {
        done_so_far += batch.len() as u64;
        if write_err.is_none() {
            match store.put_batch(&batch) {
                Ok(()) => on_batch(done_so_far, total_pending),
                Err(e) => write_err = Some(e),
            }
        }
    });
    stats.skipped = skipped;
    stats.requested += skipped;
    if let Some(e) = write_err {
        return Err(e);
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::DecodedImage;
    use mirume_fsio::LocalFs;
    use mirume_fsio::write::WriteGate;
    use mirume_grid::{SqliteThumbnails, ThumbnailSource};
    use mirume_ingest::priority;

    fn write_jpeg(path: &std::path::Path, w: u32, h: u32, rgb: [u8; 3]) -> u64 {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        let jpg = DecoderScratch::new().encode_jpeg(&DecodedImage { width: w, height: h, rgba }, 85).unwrap();
        std::fs::write(path, &jpg).unwrap();
        jpg.len() as u64
    }

    #[test]
    fn generates_skips_unchanged_and_readable_by_grid() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("photos");
        let own = dir.path().join("own");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&own).unwrap();

        let p1 = src.join("a.jpg");
        let s1 = write_jpeg(&p1, 900, 600, [200, 100, 50]);
        let p2 = src.join("b.jpg");
        let s2 = write_jpeg(&p2, 600, 900, [30, 150, 210]);
        let p3 = src.join("corrupt.jpg");
        std::fs::write(&p3, b"not a jpeg").unwrap();

        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        gate.protect(&src).unwrap();
        let db_path = own.join("thumbs.sqlite");
        let store = ThumbnailStore::open(&db_path, &gate).unwrap();

        let jobs = vec![
            ThumbJob { key: 1, path: p1, kind: MediaKind::Image, size: s1, modified: Some(100.0), orientation: None },
            ThumbJob { key: 2, path: p2, kind: MediaKind::Image, size: s2, modified: Some(200.0), orientation: Some(6) },
            ThumbJob { key: 3, path: p3, kind: MediaKind::Image, size: 10, modified: Some(300.0), orientation: None },
        ];
        let q = VolumeQueue::new(4);
        let st1 = generate_into_store(Arc::new(LocalFs), &q, &store, jobs.clone(), priority::SCAN, None, ThumbOptions::default())
            .unwrap();
        assert_eq!((st1.requested, st1.generated, st1.skipped, st1.failed), (3, 2, 0, 1));
        assert_eq!(store.count().unwrap(), 2);

        // Second pass skips both valid thumbnails and only retries the missing/failed one.
        let st2 = generate_into_store(Arc::new(LocalFs), &q, &store, jobs, priority::SCAN, None, ThumbOptions::default()).unwrap();
        assert_eq!((st2.requested, st2.generated, st2.skipped, st2.failed), (3, 0, 2, 1));

        // Verify mirume-grid reads both generated JPEGs cleanly from thumbs.sqlite.
        let grid_src = SqliteThumbnails::open(&db_path).unwrap();
        let mut reader = grid_src.open_reader().unwrap();
        let mut buf = Vec::new();
        assert!(reader.read(1, &mut buf).unwrap());
        assert!(buf.starts_with(&[0xFF, 0xD8]));
        assert!(reader.read(2, &mut buf).unwrap());
        assert!(buf.starts_with(&[0xFF, 0xD8]));
        assert!(!reader.read(3, &mut buf).unwrap());
    }
}
