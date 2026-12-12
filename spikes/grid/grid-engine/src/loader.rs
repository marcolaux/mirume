//! Thumbnail loader: a pool of threads that read JPEG blobs from the
//! thumbnail cache, decode them and scale them to the current slot size.
//!
//! The grid replaces the wanted list every frame, in priority order. Work that
//! has not started when the user scrolls on is dropped, not done late.

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::slots::{self, Slots};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use rusqlite::{Connection, OpenFlags};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoder {
    /// Pure Rust (`zune-jpeg`): full-size decode, then a SIMD resize.
    Zune,
    /// libjpeg-turbo: DCT-domain downscale while decoding, then a resize for the rest.
    Turbo,
}

#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub id: i64,
    pub slot: u32,
    /// Higher is more urgent: 3 on screen, 2 ahead, 1 behind.
    pub priority: u8,
}

pub struct Decoded {
    pub id: i64,
    pub slot: u32,
    pub priority: u8,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Where a loader thread puts a finished thumbnail itself.
#[derive(Clone)]
pub(crate) struct UploadTarget {
    pub queue: wgpu::Queue,
    pub slots: Arc<Mutex<Slots>>,
    /// The grid's current frame number.
    pub clock: Arc<AtomicU64>,
}

#[derive(Default)]
struct Counters {
    uploaded: AtomicU64,
    refused: AtomicU64,
    upload_ns: AtomicU64,
    done: AtomicU64,
    errors: AtomicU64,
    bytes: AtomicU64,
    read_ns: AtomicU64,
    decode_ns: AtomicU64,
    resize_ns: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LoaderStats {
    pub uploaded: u64,
    pub refused: u64,
    pub upload_ms: f64,
    pub done: u64,
    pub errors: u64,
    pub bytes: u64,
    pub read_ms: f64,
    pub decode_ms: f64,
    pub resize_ms: f64,
}

impl LoaderStats {
    pub fn since(&self, earlier: &LoaderStats) -> LoaderStats {
        LoaderStats {
            uploaded: self.uploaded - earlier.uploaded,
            refused: self.refused - earlier.refused,
            upload_ms: self.upload_ms - earlier.upload_ms,
            done: self.done - earlier.done,
            errors: self.errors - earlier.errors,
            bytes: self.bytes - earlier.bytes,
            read_ms: self.read_ms - earlier.read_ms,
            decode_ms: self.decode_ms - earlier.decode_ms,
            resize_ms: self.resize_ms - earlier.resize_ms,
        }
    }
}

struct Want {
    queue: VecDeque<Request>,
    in_flight: HashSet<i64>,
}

struct Shared {
    want: Mutex<Want>,
    ready: Condvar,
    stop: AtomicBool,
    counters: Counters,
}

pub struct Loader {
    shared: Arc<Shared>,
    results: Receiver<Decoded>,
    threads: Vec<JoinHandle<()>>,
}

impl Loader {
    /// With `upload`, loader threads put thumbnails in the cache themselves;
    /// without, finished thumbnails wait in `drain` for the main thread.
    pub(crate) fn new(
        thumbs: &Path,
        threads: usize,
        decoder: Decoder,
        upload: Option<UploadTarget>,
    ) -> Result<Loader, String> {
        let shared = Arc::new(Shared {
            want: Mutex::new(Want { queue: VecDeque::new(), in_flight: HashSet::new() }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            counters: Counters::default(),
        });
        let (tx, results) = mpsc::channel();
        let mut handles = Vec::new();
        for n in 0..threads.max(1) {
            // Read-only by construction: the cache is never written from here.
            let connection = Connection::open_with_flags(
                thumbs,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|e| format!("open thumbnail cache: {e}"))?;
            let shared = shared.clone();
            let tx = tx.clone();
            let upload = upload.clone();
            handles.push(
                std::thread::Builder::new()
                    .name(format!("thumb-{n}"))
                    .spawn(move || worker(shared, connection, tx, decoder, upload))
                    .map_err(|e| e.to_string())?,
            );
        }
        Ok(Loader { shared, results, threads: handles })
    }

    /// Replaces the wanted list. Items already being worked on are skipped.
    pub fn set_wanted(&self, wanted: &[Request]) {
        let mut want = self.shared.want.lock().unwrap();
        want.queue.clear();
        for r in wanted {
            if !want.in_flight.contains(&r.id) {
                want.queue.push_back(*r);
            }
        }
        let any = !want.queue.is_empty();
        drop(want);
        if any {
            self.shared.ready.notify_all();
        }
    }

    pub fn is_in_flight(&self, id: i64) -> bool {
        self.shared.want.lock().unwrap().in_flight.contains(&id)
    }

    /// Finished thumbnails, up to `max`. They stop counting as in flight only
    /// here, so nothing is requested twice while it waits to be uploaded.
    pub fn drain(&self, max: usize, out: &mut Vec<Decoded>) {
        let start = out.len();
        while out.len() - start < max {
            match self.results.try_recv() {
                Ok(d) => out.push(d),
                Err(_) => break,
            }
        }
        if out.len() > start {
            let mut want = self.shared.want.lock().unwrap();
            for d in &out[start..] {
                want.in_flight.remove(&d.id);
            }
        }
    }

    /// Counts an upload done by the main thread.
    pub fn count_upload(&self, uploaded: bool, nanos: u64) {
        let c = &self.shared.counters;
        if uploaded {
            c.uploaded.fetch_add(1, Ordering::Relaxed);
        } else {
            c.refused.fetch_add(1, Ordering::Relaxed);
        }
        c.upload_ns.fetch_add(nanos, Ordering::Relaxed);
    }

    pub fn stats(&self) -> LoaderStats {
        let c = &self.shared.counters;
        let ms = |a: &AtomicU64| a.load(Ordering::Relaxed) as f64 / 1e6;
        LoaderStats {
            uploaded: c.uploaded.load(Ordering::Relaxed),
            refused: c.refused.load(Ordering::Relaxed),
            upload_ms: ms(&c.upload_ns),
            done: c.done.load(Ordering::Relaxed),
            errors: c.errors.load(Ordering::Relaxed),
            bytes: c.bytes.load(Ordering::Relaxed),
            read_ms: ms(&c.read_ns),
            decode_ms: ms(&c.decode_ns),
            resize_ms: ms(&c.resize_ns),
        }
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.ready.notify_all();
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
    }
}

fn worker(
    shared: Arc<Shared>,
    connection: Connection,
    tx: Sender<Decoded>,
    decoder: Decoder,
    upload: Option<UploadTarget>,
) {
    let mut statement = match connection.prepare("SELECT data FROM thumbnail WHERE file_id = ?1") {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut turbo = turbojpeg::Decompressor::new().ok();
    let mut resizer = fast_image_resize::Resizer::new();
    let c = &shared.counters;
    loop {
        let request = {
            let mut want = shared.want.lock().unwrap();
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                if let Some(r) = want.queue.pop_front() {
                    want.in_flight.insert(r.id);
                    break r;
                }
                want = shared.ready.wait(want).unwrap();
            }
        };

        let t0 = Instant::now();
        let blob: Option<Vec<u8>> = statement.query_row([request.id], |row| row.get(0)).ok();
        let t1 = Instant::now();
        let decoded = blob.as_deref().and_then(|jpeg| match decoder {
            Decoder::Zune => decode_zune(jpeg),
            Decoder::Turbo => turbo.as_mut().and_then(|t| decode_turbo(t, jpeg, request.slot)),
        });
        let t2 = Instant::now();
        let fitted = decoded.and_then(|(w, h, rgba)| fit(&mut resizer, w, h, rgba, request.slot));
        let t3 = Instant::now();

        c.read_ns.fetch_add((t1 - t0).as_nanos() as u64, Ordering::Relaxed);
        c.decode_ns.fetch_add((t2 - t1).as_nanos() as u64, Ordering::Relaxed);
        c.resize_ns.fetch_add((t3 - t2).as_nanos() as u64, Ordering::Relaxed);
        if let Some(b) = &blob {
            c.bytes.fetch_add(b.len() as u64, Ordering::Relaxed);
        }
        match fitted {
            Some((width, height, rgba)) if upload.is_some() => {
                c.done.fetch_add(1, Ordering::Relaxed);
                let target = upload.as_ref().unwrap();
                let started = Instant::now();
                let stamp = target.clock.load(Ordering::Acquire) * 4 + request.priority as u64;
                let claimed = {
                    let mut s = target.slots.lock().unwrap();
                    if s.size != request.slot || s.map.contains_key(&request.id) {
                        None
                    } else {
                        s.claim(request.id, stamp).map(|slot| (slot, s.texture.clone(), s.generation))
                    }
                };
                match claimed {
                    Some((slot, texture, generation)) => {
                        slots::write(&target.queue, &texture, slot, width, height, &rgba);
                        let stamp = target.clock.load(Ordering::Acquire) * 4 + request.priority as u64;
                        target.slots.lock().unwrap().finish(request.id, slot, width, height, generation, stamp);
                        c.uploaded.fetch_add(1, Ordering::Relaxed);
                    }
                    None => {
                        c.refused.fetch_add(1, Ordering::Relaxed);
                    }
                }
                c.upload_ns.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                shared.want.lock().unwrap().in_flight.remove(&request.id);
            }
            Some((width, height, rgba)) => {
                c.done.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(Decoded {
                    id: request.id,
                    slot: request.slot,
                    priority: request.priority,
                    width,
                    height,
                    rgba,
                });
            }
            None => {
                c.errors.fetch_add(1, Ordering::Relaxed);
                // Leave it in flight so it is not retried every frame.
            }
        }
    }
}

fn decode_zune(jpeg: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    Some((info.width as u32, info.height as u32, pixels))
}

fn decode_turbo(t: &mut turbojpeg::Decompressor, jpeg: &[u8], slot: u32) -> Option<(u32, u32, Vec<u8>)> {
    let header = t.read_header(jpeg).ok()?;
    let long = header.width.max(header.height);
    // The smallest DCT scale that still covers the slot.
    let factor = [
        turbojpeg::ScalingFactor::ONE_EIGHTH,
        turbojpeg::ScalingFactor::ONE_QUARTER,
        turbojpeg::ScalingFactor::ONE_HALF,
        turbojpeg::ScalingFactor::ONE,
    ]
    .into_iter()
    .find(|f| f.scale(long) >= slot as usize)
    .unwrap_or(turbojpeg::ScalingFactor::ONE);
    t.set_scaling_factor(factor).ok()?;
    let (w, h) = (factor.scale(header.width), factor.scale(header.height));
    let mut pixels = vec![0u8; w * h * 4];
    let image = turbojpeg::Image {
        pixels: &mut pixels[..],
        width: w,
        pitch: w * 4,
        height: h,
        format: turbojpeg::PixelFormat::RGBA,
    };
    t.decompress(jpeg, image).ok()?;
    Some((w as u32, h as u32, pixels))
}

/// Scales so the long edge is at most `slot`.
fn fit(
    resizer: &mut fast_image_resize::Resizer,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    slot: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    use fast_image_resize::images::Image;
    use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions};
    let long = w.max(h);
    if long <= slot {
        return Some((w, h, rgba));
    }
    let scale = slot as f64 / long as f64;
    let (nw, nh) = (((w as f64 * scale).round() as u32).max(1), ((h as f64 * scale).round() as u32).max(1));
    let src = Image::from_vec_u8(w, h, rgba, PixelType::U8x4).ok()?;
    let mut dst = Image::new(nw, nh, PixelType::U8x4);
    resizer
        .resize(&src, &mut dst, &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear)))
        .ok()?;
    Some((nw, nh, dst.into_vec()))
}
