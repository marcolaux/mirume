//! Thumbnail loader: a pool of threads that read encoded thumbnails from the
//! [`ThumbnailSource`], decode them, scale them to the current cell size and
//! upload them into the cache themselves (on the main thread an upload cost
//! 3–7 ms a frame in the spike; here about 0.05 ms, off the frame).
//!
//! The renderer replaces the wanted list every frame, in priority order. Work
//! that has not started when the user scrolls on is dropped, not done late.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Instant;

use crate::cache::{self, CLASS_PX, Cache, Class};
use crate::source::{SourceError, ThumbnailReader, ThumbnailSource};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Decoder {
    /// Pure Rust (`zune-jpeg`): full-size decode, then a SIMD resize. Builds everywhere.
    #[default]
    Zune,
    /// libjpeg-turbo: scales in the DCT while decoding. Needs the `turbojpeg` feature.
    #[cfg(feature = "turbojpeg")]
    Turbo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: i64,
    pub class: Class,
    /// Higher is more urgent: 3 on screen, 2 ahead, 1 behind.
    pub priority: u8,
    /// True when loading the untouched original embedded thumbnail (`\` toggle).
    pub original: bool,
}

#[derive(Default)]
struct Counters {
    uploaded: AtomicU64,
    refused: AtomicU64,
    upload_ns: AtomicU64,
    done: AtomicU64,
    missing: AtomicU64,
    errors: AtomicU64,
    bytes: AtomicU64,
    read_ns: AtomicU64,
    decode_ns: AtomicU64,
    resize_ns: AtomicU64,
}

/// Cumulative loader counters.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoaderStats {
    pub uploaded: u64,
    /// Decoded but not uploaded: the cache was full of more urgent tiles, or
    /// the size class changed meanwhile.
    pub refused: u64,
    pub upload_ms: f64,
    pub done: u64,
    /// Ids the source has no thumbnail for.
    pub missing: u64,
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
            missing: self.missing - earlier.missing,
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
    in_flight: HashSet<(i64, bool)>,
    /// Ids that have no thumbnail or failed to decode: not asked for again
    /// until the item list changes, so a hole never keeps the grid busy.
    failed: HashSet<(i64, bool)>,
    /// In-flight keys invalidated mid-decode; their stale pixels are dropped.
    stale_in_flight: HashSet<(i64, bool)>,
}

struct Shared {
    want: Mutex<Want>,
    ready: Condvar,
    stop: AtomicBool,
    counters: Counters,
    /// Bumped whenever a request settles for good (uploaded, or found to
    /// have no usable thumbnail), after its result is visible to the
    /// renderer, so the renderer knows to draw once more.
    settled: AtomicU64,
}

/// Where a loader thread puts a finished thumbnail.
#[derive(Clone)]
pub(crate) struct UploadTarget {
    pub queue: wgpu::Queue,
    pub cache: Arc<Mutex<Cache>>,
    /// The renderer's current frame number.
    pub clock: Arc<AtomicU64>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Loader {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Loader {
    pub(crate) fn new(
        source: &dyn ThumbnailSource,
        threads: usize,
        decoder: Decoder,
        target: UploadTarget,
    ) -> Result<Loader, SourceError> {
        let shared = Arc::new(Shared {
            want: Mutex::new(Want {
                queue: VecDeque::new(),
                in_flight: HashSet::new(),
                failed: HashSet::new(),
                stale_in_flight: HashSet::new(),
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            counters: Counters::default(),
            settled: AtomicU64::new(0),
        });
        let mut handles = Vec::new();
        for n in 0..threads.max(1) {
            let reader = source.open_reader()?;
            let shared = shared.clone();
            let target = target.clone();
            handles.push(
                std::thread::Builder::new()
                    .name(format!("mirume-thumb-{n}"))
                    .spawn(move || worker(shared, reader, decoder, target))
                    .map_err(|e| SourceError(format!("loader thread: {e}")))?,
            );
        }
        Ok(Loader { shared, threads: handles })
    }

    /// Replaces the wanted list. Items being worked on, or known to have no
    /// thumbnail, are skipped.
    pub fn set_wanted(&self, wanted: &[Request]) {
        let mut want = lock(&self.shared.want);
        want.queue.clear();
        for r in wanted {
            let key = (r.id, r.original);
            if !want.in_flight.contains(&key) && !want.failed.contains(&key) {
                want.queue.push_back(*r);
            }
        }
        let any = !want.queue.is_empty();
        drop(want);
        if any {
            self.shared.ready.notify_all();
        }
    }

    /// Whether `(id, original)` has no thumbnail (so a placeholder there is final).
    pub fn is_failed(&self, id: i64, original: bool) -> bool {
        lock(&self.shared.want).failed.contains(&(id, original))
    }

    /// Forgets failures (after a new item list: thumbnails may exist now).
    pub fn clear_failed(&self) {
        lock(&self.shared.want).failed.clear();
    }

    /// Invalidates queued, failed, and in-flight requests for `ids` and bumps
    /// `settled` so the renderer knows to draw another frame and reload them.
    pub fn invalidate_ids(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let mut want = lock(&self.shared.want);
        for &id in ids {
            for orig in [false, true] {
                let key = (id, orig);
                want.failed.remove(&key);
                if want.in_flight.contains(&key) {
                    want.stale_in_flight.insert(key);
                }
            }
        }
        want.queue.retain(|r| !ids.contains(&r.id));
        drop(want);
        self.shared.settled.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether anything is queued or being worked on.
    pub fn busy(&self) -> bool {
        let want = lock(&self.shared.want);
        !want.queue.is_empty() || !want.in_flight.is_empty()
    }

    /// Uploads so far.
    pub fn upload_count(&self) -> u64 {
        self.shared.counters.uploaded.load(Ordering::Acquire)
    }

    /// Requests settled so far (uploads plus final failures). Read it before
    /// building a frame: if it has moved by the time the frame is done,
    /// something the frame could not show has arrived.
    pub fn settled_count(&self) -> u64 {
        self.shared.settled.load(Ordering::Acquire)
    }

    pub fn stats(&self) -> LoaderStats {
        let c = &self.shared.counters;
        let ms = |a: &AtomicU64| a.load(Ordering::Relaxed) as f64 / 1e6;
        LoaderStats {
            uploaded: c.uploaded.load(Ordering::Relaxed),
            refused: c.refused.load(Ordering::Relaxed),
            upload_ms: ms(&c.upload_ns),
            done: c.done.load(Ordering::Relaxed),
            missing: c.missing.load(Ordering::Relaxed),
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

fn worker(shared: Arc<Shared>, mut reader: Box<dyn ThumbnailReader>, decoder: Decoder, target: UploadTarget) {
    let mut jpeg = Vec::new();
    let mut scaler = Scaler::new(decoder);
    let c = &shared.counters;
    loop {
        let request = {
            let mut want = lock(&shared.want);
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                if let Some(r) = want.queue.pop_front() {
                    want.in_flight.insert((r.id, r.original));
                    break r;
                }
                want = shared.ready.wait(want).unwrap_or_else(|e| e.into_inner());
            }
        };

        let edge = CLASS_PX[request.class as usize];
        let key = (request.id, request.original);
        let t0 = Instant::now();
        let found = if request.original {
            reader.read_original(request.id, &mut jpeg)
        } else {
            reader.read(request.id, &mut jpeg)
        };
        let t1 = Instant::now();
        c.read_ns.fetch_add((t1 - t0).as_nanos() as u64, Ordering::Relaxed);
        let pixels = match found {
            Ok(true) => {
                c.bytes.fetch_add(jpeg.len() as u64, Ordering::Relaxed);
                scaler.decode_fit(&jpeg, edge, c)
            }
            Ok(false) => {
                c.missing.fetch_add(1, Ordering::Relaxed);
                None
            }
            Err(_) => None,
        };
        let stale = {
            let mut want = lock(&shared.want);
            want.stale_in_flight.remove(&key)
        };
        if stale {
            lock(&shared.want).in_flight.remove(&key);
            shared.settled.fetch_add(1, Ordering::AcqRel);
            continue;
        }
        let Some((width, height, rgba)) = pixels else {
            if !matches!(found, Ok(false)) {
                c.errors.fetch_add(1, Ordering::Relaxed);
            }
            let mut want = lock(&shared.want);
            want.in_flight.remove(&key);
            want.failed.insert(key);
            drop(want);
            shared.settled.fetch_add(1, Ordering::AcqRel);
            continue;
        };
        c.done.fetch_add(1, Ordering::Relaxed);

        let started = Instant::now();
        let stamp = target.clock.load(Ordering::Acquire) * 4 + request.priority as u64;
        let claimed = {
            let mut cache = lock(&target.cache);
            if cache.class != request.class {
                None
            } else {
                let generation = cache.pool.generation;
                cache
                    .pool
                    .claim_variant(request.id, request.class, request.original, stamp)
                    .map(|cell| (cell, cache.texture.clone(), generation))
            }
        };
        match claimed {
            Some((cell, texture, generation)) => {
                let r = cache::Resident { cell, w: 0, h: 0, ready: false };
                cache::write(&target.queue, &texture, r.page(), r.origin(request.class), width, height, &rgba);
                let stamp = target.clock.load(Ordering::Acquire) * 4 + request.priority as u64;
                lock(&target.cache).pool.finish_variant(
                    request.id,
                    request.class,
                    request.original,
                    cell,
                    width,
                    height,
                    generation,
                    stamp,
                );
                c.uploaded.fetch_add(1, Ordering::AcqRel);
                shared.settled.fetch_add(1, Ordering::AcqRel);
            }
            None => {
                c.refused.fetch_add(1, Ordering::Relaxed);
            }
        }
        c.upload_ns.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        lock(&shared.want).in_flight.remove(&key);
    }
}

/// Decodes and scales on one loader thread, reusing its buffers.
struct Scaler {
    decoder: Decoder,
    resizer: fast_image_resize::Resizer,
    #[cfg(feature = "turbojpeg")]
    turbo: Option<turbojpeg::Decompressor>,
}

impl Scaler {
    fn new(decoder: Decoder) -> Scaler {
        Scaler {
            decoder,
            resizer: fast_image_resize::Resizer::new(),
            #[cfg(feature = "turbojpeg")]
            turbo: turbojpeg::Decompressor::new().ok(),
        }
    }

    /// RGBA with the long edge at most `edge`.
    fn decode_fit(&mut self, jpeg: &[u8], edge: u32, c: &Counters) -> Option<(u32, u32, Vec<u8>)> {
        let t0 = Instant::now();
        let decoded = match self.decoder {
            Decoder::Zune => decode_zune(jpeg),
            #[cfg(feature = "turbojpeg")]
            Decoder::Turbo => self.turbo.as_mut().and_then(|t| decode_turbo(t, jpeg, edge)),
        };
        let t1 = Instant::now();
        let fitted = decoded.and_then(|(w, h, rgba)| fit(&mut self.resizer, w, h, rgba, edge));
        c.decode_ns.fetch_add((t1 - t0).as_nanos() as u64, Ordering::Relaxed);
        c.resize_ns.fetch_add(t1.elapsed().as_nanos() as u64, Ordering::Relaxed);
        fitted
    }
}

pub(crate) fn decode_zune(jpeg: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (w, h) = (info.width as u32, info.height as u32);
    (pixels.len() == (w * h * 4) as usize && w > 0 && h > 0).then_some((w, h, pixels))
}

#[cfg(feature = "turbojpeg")]
fn decode_turbo(t: &mut turbojpeg::Decompressor, jpeg: &[u8], edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    let header = t.read_header(jpeg).ok()?;
    let long = header.width.max(header.height);
    // The smallest DCT scale that still covers the cell.
    let factor = [
        turbojpeg::ScalingFactor::ONE_EIGHTH,
        turbojpeg::ScalingFactor::ONE_QUARTER,
        turbojpeg::ScalingFactor::ONE_HALF,
        turbojpeg::ScalingFactor::ONE,
    ]
    .into_iter()
    .find(|f| f.scale(long) >= edge as usize)
    .unwrap_or(turbojpeg::ScalingFactor::ONE);
    t.set_scaling_factor(factor).ok()?;
    let (w, h) = (factor.scale(header.width), factor.scale(header.height));
    let mut pixels = vec![0u8; w * h * 4];
    let image = turbojpeg::Image { pixels: &mut pixels[..], width: w, pitch: w * 4, height: h, format: turbojpeg::PixelFormat::RGBA };
    t.decompress(jpeg, image).ok()?;
    Some((w as u32, h as u32, pixels))
}

/// Scales so the long edge is at most `edge`.
fn fit(resizer: &mut fast_image_resize::Resizer, w: u32, h: u32, rgba: Vec<u8>, edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    use fast_image_resize::images::Image;
    use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions};
    let long = w.max(h);
    if long <= edge {
        return Some((w, h, rgba));
    }
    let scale = edge as f64 / long as f64;
    let (nw, nh) = (((w as f64 * scale).round() as u32).clamp(1, edge), ((h as f64 * scale).round() as u32).clamp(1, edge));
    let src = Image::from_vec_u8(w, h, rgba, PixelType::U8x4).ok()?;
    let mut dst = Image::new(nw, nh, PixelType::U8x4);
    resizer.resize(&src, &mut dst, &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))).ok()?;
    Some((nw, nh, dst.into_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_the_aspect_and_the_bound() {
        let mut r = fast_image_resize::Resizer::new();
        let (w, h, px) = fit(&mut r, 512, 341, vec![128; 512 * 341 * 4], 128).unwrap();
        assert_eq!((w, h), (128, 85));
        assert_eq!(px.len(), (w * h * 4) as usize);
        let (w, h, _) = fit(&mut r, 100, 50, vec![0; 100 * 50 * 4], 128).unwrap();
        assert_eq!((w, h), (100, 50));
        let (w, h, _) = fit(&mut r, 4000, 3, vec![0; 4000 * 3 * 4], 256).unwrap();
        assert_eq!((w, h), (256, 1));
    }

    #[test]
    fn garbage_does_not_decode() {
        assert!(decode_zune(b"not a jpeg").is_none());
        assert!(decode_zune(&[]).is_none());
    }
}
