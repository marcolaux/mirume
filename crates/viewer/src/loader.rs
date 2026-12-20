//! Asynchronous embedded-preview loader with neighbour prefetch and a bounded
//! in-memory LRU cache.
//!
//! Workers read through [`PreviewProvider`] (by default [`FsPreviewProvider`],
//! which calls [`mirume_media::DecoderScratch::load_preview`] over read-only
//! [`SourceFs`]) and store decoded RGBA8 images in RAM. The render thread
//! promotes active/prefetched images to GPU textures on its own thread,
//! avoiding any wgpu 30 `write_texture` vs `Queue::submit` contention while
//! keeping neighbour switches instantaneous.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Instant;

use mirume_fsio::SourceFs;
use mirume_media::{DecodedImage, DecoderScratch, PreviewPurpose, VIEWER_MAX_EDGE};

use crate::model::{RenditionKey, ViewerItem};

/// Supplies an oriented RGBA8 preview for one [`ViewerItem`].
pub trait PreviewProvider: Send + Sync {
    fn load(&self, item: &ViewerItem, max_edge: u32, scratch: &mut DecoderScratch) -> Option<DecodedImage>;
}

/// Default provider: reads source media read-only through [`SourceFs`] and
/// extracts embedded RAW previews / JPEGs / HEIFs / video posters via
/// `mirume-media`.
pub struct FsPreviewProvider {
    fs: Arc<dyn SourceFs>,
}

impl FsPreviewProvider {
    pub fn new(fs: Arc<dyn SourceFs>) -> Self {
        Self { fs }
    }
}

impl PreviewProvider for FsPreviewProvider {
    fn load(&self, item: &ViewerItem, max_edge: u32, scratch: &mut DecoderScratch) -> Option<DecodedImage> {
        scratch
            .load_preview(&*self.fs, &item.path, item.kind, PreviewPurpose::Viewer, max_edge, item.orientation)
            .ok()
            .map(|(img, _)| img)
    }
}

/// In-memory preview provider for unit and GPU integration tests.
#[derive(Clone, Default)]
pub struct MemoryPreviews(pub Arc<HashMap<i64, DecodedImage>>);

impl PreviewProvider for MemoryPreviews {
    fn load(&self, item: &ViewerItem, _max_edge: u32, _scratch: &mut DecoderScratch) -> Option<DecodedImage> {
        self.0.get(&item.id).cloned()
    }
}

/// One decoded preview held in the RAM LRU cache.
#[derive(Clone, Debug)]
pub struct LoadedPreview {
    pub id: i64,
    pub rendition: RenditionKey,
    pub image: Arc<DecodedImage>,
    pub decode_ms: f64,
}

#[derive(Clone, Debug)]
pub struct LoaderOptions {
    pub threads: usize,
    pub max_edge: u32,
    /// Maximum decoded preview images retained in RAM (covers current + neighbours).
    pub max_cached: usize,
    /// Maximum total pixel bytes retained in RAM.
    pub max_bytes: usize,
    /// Neighbours prefetched ahead of the travel direction.
    pub prefetch_ahead: usize,
    /// Neighbours prefetched behind the travel direction.
    pub prefetch_behind: usize,
}

impl Default for LoaderOptions {
    fn default() -> Self {
        Self {
            threads: 3,
            max_edge: VIEWER_MAX_EDGE,
            max_cached: 16,
            max_bytes: 192 * 1024 * 1024,
            prefetch_ahead: 2,
            prefetch_behind: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LoaderStats {
    pub decoded: u64,
    pub failed: u64,
    pub cached: usize,
    pub cached_bytes: usize,
    pub last_decode_ms: f64,
}

struct Entry {
    preview: LoadedPreview,
    bytes: usize,
    touch: u64,
}

struct State {
    queue: VecDeque<ViewerItem>,
    wanted_keys: Vec<RenditionKey>,
    in_flight: HashSet<RenditionKey>,
    failed: HashSet<RenditionKey>,
    cache: HashMap<RenditionKey, Entry>,
    cached_bytes: usize,
    clock: u64,
    decoded: u64,
    failed_count: u64,
    last_decode_ms: f64,
}

struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    stop: AtomicBool,
    /// Bumped whenever the wanted rendition window changes so workers skip
    /// stale decodes during rapid arrow-key scrubbing.
    generation: AtomicU64,
    /// Bumped after every cache insert or final failure so the render thread
    /// never drops the final frame once an item settles.
    settled: AtomicU64,
    max_edge: u32,
    max_cached: usize,
    max_bytes: usize,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct PreviewLoader {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl PreviewLoader {
    pub fn new(provider: Arc<dyn PreviewProvider>, options: LoaderOptions) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                wanted_keys: Vec::new(),
                in_flight: HashSet::new(),
                failed: HashSet::new(),
                cache: HashMap::new(),
                cached_bytes: 0,
                clock: 0,
                decoded: 0,
                failed_count: 0,
                last_decode_ms: 0.0,
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            settled: AtomicU64::new(0),
            max_edge: options.max_edge.max(1),
            max_cached: options.max_cached.max(1),
            max_bytes: options.max_bytes.max(16 * 1024 * 1024),
        });
        let mut threads = Vec::new();
        for n in 0..options.threads.max(1) {
            let shared = Arc::clone(&shared);
            let provider = Arc::clone(&provider);
            if let Ok(h) = std::thread::Builder::new()
                .name(format!("mirume-viewer-{n}"))
                .spawn(move || worker(shared, provider))
            {
                threads.push(h);
            }
        }
        Self { shared, threads }
    }

    /// Replaces the wanted list (ordered highest priority first: active item,
    /// then neighbours ahead, then neighbours behind). Items already cached,
    /// in flight, or known to have failed for the same [`RenditionKey`] are skipped.
    pub fn set_wanted(&self, wanted: &[ViewerItem]) {
        let new_keys: Vec<RenditionKey> = wanted.iter().map(ViewerItem::rendition_key).collect();
        let mut st = lock(&self.shared.state);
        if st.wanted_keys != new_keys {
            st.wanted_keys = new_keys;
            self.shared.generation.fetch_add(1, Ordering::AcqRel);
        }
        st.queue.clear();
        for item in wanted {
            let key = item.rendition_key();
            if !st.cache.contains_key(&key) && !st.in_flight.contains(&key) && !st.failed.contains(&key) {
                st.queue.push_back(item.clone());
            }
        }
        let any = !st.queue.is_empty();
        drop(st);
        if any {
            self.shared.ready.notify_all();
        }
    }

    /// Places `item` at the front of the decode queue if its [`RenditionKey`] is not
    /// already cached, in flight, or known to have failed (used to recover immediately
    /// when `DevelopEngine` needs an active item whose RAM preview was evicted).
    pub fn request_priority(&self, item: ViewerItem) {
        let key = item.rendition_key();
        let mut st = lock(&self.shared.state);
        if !st.wanted_keys.contains(&key) {
            st.wanted_keys.push(key);
        }
        if st.cache.contains_key(&key) || st.in_flight.contains(&key) || st.failed.contains(&key) {
            return;
        }
        st.queue.retain(|q| q.rendition_key() != key);
        st.queue.push_front(item);
        drop(st);
        self.shared.ready.notify_one();
    }

    /// Returns a cached preview for an exact [`RenditionKey`] (and marks it
    /// most-recently used).
    pub fn get_rendition(&self, key: RenditionKey) -> Option<LoadedPreview> {
        let mut st = lock(&self.shared.state);
        st.clock += 1;
        let now = st.clock;
        st.cache.get_mut(&key).map(|e| {
            e.touch = now;
            e.preview.clone()
        })
    }

    /// Returns the most recently used cached preview matching `id` (and marks it
    /// most-recently used). Prefer [`Self::get_rendition`] when RAW/companion
    /// JPEG renditions share the same `id`.
    pub fn get(&self, id: i64) -> Option<LoadedPreview> {
        let mut st = lock(&self.shared.state);
        st.clock += 1;
        let now = st.clock;
        let best_key = st
            .cache
            .iter()
            .filter(|(k, _)| k.id == id)
            .max_by_key(|(_, e)| e.touch)
            .map(|(&k, _)| k)?;
        st.cache.get_mut(&best_key).map(|e| {
            e.touch = now;
            e.preview.clone()
        })
    }

    pub fn is_failed_rendition(&self, key: RenditionKey) -> bool {
        lock(&self.shared.state).failed.contains(&key)
    }

    pub fn is_failed(&self, id: i64) -> bool {
        lock(&self.shared.state).failed.iter().any(|k| k.id == id)
    }

    pub fn clear_failed(&self) {
        lock(&self.shared.state).failed.clear();
    }

    /// Evicts all cached previews, clears previous decode failures, and bumps
    /// generation so subsequent requests decode fresh bytes from disk.
    pub fn clear_all(&self) {
        let mut st = lock(&self.shared.state);
        st.cache.clear();
        st.cached_bytes = 0;
        st.failed.clear();
        st.queue.clear();
        st.wanted_keys.clear();
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        self.shared.settled.fetch_add(1, Ordering::AcqRel);
    }

    pub fn settled_count(&self) -> u64 {
        self.shared.settled.load(Ordering::Acquire)
    }

    pub fn stats(&self) -> LoaderStats {
        let st = lock(&self.shared.state);
        LoaderStats {
            decoded: st.decoded,
            failed: st.failed_count,
            cached: st.cache.len(),
            cached_bytes: st.cached_bytes,
            last_decode_ms: st.last_decode_ms,
        }
    }
}

impl Drop for PreviewLoader {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.ready.notify_all();
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
    }
}

fn worker(shared: Arc<Shared>, provider: Arc<dyn PreviewProvider>) {
    let mut scratch = DecoderScratch::new();
    loop {
        let (item, rkey, epoch) = {
            let mut st = lock(&shared.state);
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                if let Some(next) = st.queue.pop_front() {
                    let key = next.rendition_key();
                    if st.cache.contains_key(&key) || st.in_flight.contains(&key) || st.failed.contains(&key) {
                        continue;
                    }
                    let epoch = shared.generation.load(Ordering::Acquire);
                    st.in_flight.insert(key);
                    break (next, key, epoch);
                }
                st = shared.ready.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };

        // Stale-generation guard before calling provider.load (avoids wasted decode when
        // wanted window changed between popping and starting).
        if shared.generation.load(Ordering::Acquire) != epoch {
            let mut st = lock(&shared.state);
            if !st.wanted_keys.contains(&rkey) {
                st.in_flight.remove(&rkey);
                continue;
            }
        }

        let t0 = Instant::now();
        let loaded = provider.load(&item, shared.max_edge, &mut scratch);
        let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let mut st = lock(&shared.state);
        st.in_flight.remove(&rkey);
        // If the user scrubbed past this item while it was decoding, discard the stale
        // result instead of evicting currently visible/wanted entries from the LRU cache.
        if shared.generation.load(Ordering::Acquire) != epoch && !st.wanted_keys.contains(&rkey) {
            continue;
        }
        match loaded {
            Some(img) => {
                let bytes = img.rgba.len();
                st.clock += 1;
                let touch = st.clock;
                st.decoded += 1;
                st.last_decode_ms = decode_ms;
                let entry = Entry {
                    preview: LoadedPreview { id: item.id, rendition: rkey, image: Arc::new(img), decode_ms },
                    bytes,
                    touch,
                };
                if let Some(old) = st.cache.insert(rkey, entry) {
                    st.cached_bytes = st.cached_bytes.saturating_sub(old.bytes);
                }
                st.cached_bytes += bytes;
                evict_lru(&mut st, rkey, shared.max_cached, shared.max_bytes);
            }
            None => {
                st.failed.insert(rkey);
                st.failed_count += 1;
            }
        }
        drop(st);
        shared.settled.fetch_add(1, Ordering::AcqRel);
    }
}

fn evict_lru(st: &mut State, keep_key: RenditionKey, max_cached: usize, max_bytes: usize) {
    while st.cache.len() > max_cached || (st.cache.len() > 1 && st.cached_bytes > max_bytes) {
        let victim = st
            .cache
            .iter()
            .filter(|&(&k, _)| k != keep_key)
            .min_by_key(|(_, e)| e.touch)
            .map(|(&k, _)| k);
        let Some(k) = victim else { break };
        if let Some(old) = st.cache.remove(&k) {
            st.cached_bytes = st.cached_bytes.saturating_sub(old.bytes);
        }
    }
}

/// Builds the ordered wanted list for `current` in `items`: active item first,
/// then up to `ahead` items in `direction`, then up to `behind` items in the
/// opposite direction.
pub fn wanted_window(
    items: &[ViewerItem],
    current: usize,
    direction: i8,
    ahead: usize,
    behind: usize,
) -> Vec<ViewerItem> {
    if current >= items.len() {
        return Vec::new();
    }
    let dir: isize = if direction >= 0 { 1 } else { -1 };
    let mut out = Vec::with_capacity(1 + ahead + behind);
    out.push(items[current].clone());
    for step in 1..=ahead as isize {
        let idx = current as isize + dir * step;
        if idx >= 0 && (idx as usize) < items.len() {
            out.push(items[idx as usize].clone());
        }
    }
    for step in 1..=behind as isize {
        let idx = current as isize - dir * step;
        if idx >= 0 && (idx as usize) < items.len() {
            out.push(items[idx as usize].clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_core::MediaKind;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn wanted_window_orders_current_then_ahead_then_behind() {
        let items: Vec<_> = (0..6)
            .map(|id| ViewerItem { id, path: PathBuf::from(format!("{id}.jpg")), kind: MediaKind::Image, orientation: None })
            .collect();
        let fwd: Vec<_> = wanted_window(&items, 2, 1, 2, 1).into_iter().map(|i| i.id).collect();
        assert_eq!(fwd, [2, 3, 4, 1]);
        let back: Vec<_> = wanted_window(&items, 2, -1, 2, 1).into_iter().map(|i| i.id).collect();
        assert_eq!(back, [2, 1, 0, 3]);
    }

    #[test]
    fn loader_decodes_prefetches_and_evicts_lru() {
        let mut map = HashMap::new();
        for id in 0..5 {
            map.insert(id, DecodedImage { width: 64, height: 64, rgba: vec![id as u8; 64 * 64 * 4] });
        }
        let loader = PreviewLoader::new(
            Arc::new(MemoryPreviews(Arc::new(map))),
            LoaderOptions { threads: 2, max_cached: 3, ..Default::default() },
        );
        let items: Vec<_> = (0..5)
            .map(|id| ViewerItem { id, path: PathBuf::new(), kind: MediaKind::Image, orientation: None })
            .collect();
        loader.set_wanted(&items[..3]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while loader.settled_count() < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(loader.get(0).is_some());
        assert!(loader.get(1).is_some());
        assert!(loader.get(2).is_some());

        // Requesting 2 more items evicts LRU to stay within max_cached = 3.
        loader.set_wanted(&items[3..5]);
        while loader.settled_count() < 5 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(loader.stats().cached <= 3);

        // Priority re-requesting an evicted item re-decodes and restores it into cache.
        assert_eq!(LoaderOptions::default().max_cached, 16);
        assert!(loader.get(0).is_none());
        loader.request_priority(items[0].clone());
        while loader.settled_count() < 6 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(loader.get(0).is_some());
    }

    #[test]
    fn loader_keeps_raw_and_companion_jpeg_with_same_id_separate() {
        struct PathPreviewProvider;
        impl PreviewProvider for PathPreviewProvider {
            fn load(&self, item: &ViewerItem, _max_edge: u32, _scratch: &mut DecoderScratch) -> Option<DecodedImage> {
                let tag = match item.kind {
                    MediaKind::Raw => 10,
                    MediaKind::Image => 220,
                    _ => 99,
                };
                Some(DecodedImage { width: 8, height: 8, rgba: vec![tag; 8 * 8 * 4] })
            }
        }

        let loader = PreviewLoader::new(
            Arc::new(PathPreviewProvider),
            LoaderOptions { threads: 1, max_cached: 4, ..Default::default() },
        );
        let raw_item = ViewerItem {
            id: 77,
            path: PathBuf::from("/shot/DSC00077.ARW"),
            kind: MediaKind::Raw,
            orientation: Some(1),
        };
        let jpg_item = ViewerItem {
            id: 77,
            path: PathBuf::from("/shot/DSC00077.JPG"),
            kind: MediaKind::Image,
            orientation: Some(1),
        };
        let rkey_raw = raw_item.rendition_key();
        let rkey_jpg = jpg_item.rendition_key();

        let deadline = Instant::now() + Duration::from_secs(5);
        loader.set_wanted(std::slice::from_ref(&raw_item));
        while loader.settled_count() < 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(loader.get_rendition(rkey_raw).unwrap().image.rgba[0], 10);
        assert!(loader.get_rendition(rkey_jpg).is_none());

        // Toggle to companion JPEG sharing id == 77: immediately decodes companion
        // without colliding with cached RAW entry.
        loader.set_wanted(std::slice::from_ref(&jpg_item));
        while loader.settled_count() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(loader.get_rendition(rkey_jpg).unwrap().image.rgba[0], 220);
        // Both renditions remain cached simultaneously for instant toggling.
        assert_eq!(loader.get_rendition(rkey_raw).unwrap().image.rgba[0], 10);
        assert_eq!(loader.stats().cached, 2);
        assert_eq!(loader.stats().decoded, 2);

        // Toggling back and forth hits cache with zero extra decodes.
        loader.set_wanted(std::slice::from_ref(&raw_item));
        loader.set_wanted(std::slice::from_ref(&jpg_item));
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(loader.stats().decoded, 2);
    }
}
