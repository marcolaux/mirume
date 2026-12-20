//! The GPU thumbnail cache: one texture array of 512 × 512 pages. Each page
//! is cut into cells of one size class (one 512 px cell, four 256 px cells or
//! sixteen 128 px cells), so the same memory serves every tile size.
//!
//! **Why pages:** the spike made a new 256 MB array whenever the tile size
//! crossed 128 or 256 px. The frame after that was 17–26 ms late: wgpu
//! zero-fills a texture the first time it is bound, and the kernel commits
//! the fresh 256 MB on first touch. Here the array is made once. A size
//! change only changes which class new thumbnails are cut to; pages of the
//! old class are taken over one by one as the least recently needed, and
//! until then the old thumbnails stay drawable (slightly soft) instead of
//! placeholders. The class also has hysteresis, so a drag across a boundary
//! does not flip it back and forth.
//!
//! The allocator ([`Pool`]) is plain data, shared behind a mutex: a loader
//! thread claims a cell under a short lock, uploads its own thumbnail, and
//! marks it ready. The renderer only stamps what it needs and draws what is
//! ready. The least recently needed cell is evicted first, never one stamped
//! for the current frame, and never one being written.

use std::collections::{HashMap, HashSet};

/// Edge of a page, in pixels.
pub const PAGE: u32 = 512;
/// Cell edge of each class, largest first.
pub const CLASS_PX: [u32; 3] = [512, 256, 128];
/// Most cells a page can hold (class 2: 4 × 4).
const MAX_CELLS: u32 = 16;
/// A larger class is kept until the tile is this fraction of the next
/// smaller class's edge (only ever sharper than needed, never softer).
pub const HYSTERESIS: f64 = 0.8;

/// A size class: an index into [`CLASS_PX`].
pub type Class = u8;

pub fn cells_per_page(class: Class) -> u32 {
    let n = PAGE / CLASS_PX[class as usize];
    n * n
}

/// The class for a tile `tile_px` pixels across: the smallest cell that
/// covers it, except that the `current` larger class is kept within the
/// hysteresis band.
pub fn class_for(tile_px: f64, current: Option<Class>) -> Class {
    let need: Class = if tile_px <= CLASS_PX[2] as f64 {
        2
    } else if tile_px <= CLASS_PX[1] as f64 {
        1
    } else {
        0
    };
    match current {
        Some(c) if c < need && tile_px >= CLASS_PX[c as usize + 1] as f64 * HYSTERESIS => c,
        _ => need,
    }
}

/// A cell holding (or receiving) a thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resident {
    /// `page * 16 + index in page`.
    pub cell: u32,
    pub w: u16,
    pub h: u16,
    /// False while the pixels are being written.
    pub ready: bool,
    /// True when invalidated while waiting for a fresh upload to replace it.
    pub stale: bool,
}

impl Resident {
    pub fn page(&self) -> u32 {
        self.cell / MAX_CELLS
    }

    /// Top-left pixel of the cell within its page.
    pub fn origin(&self, class: Class) -> (u32, u32) {
        cell_origin(self.cell, class)
    }
}

fn cell_origin(cell: u32, class: Class) -> (u32, u32) {
    let edge = CLASS_PX[class as usize];
    let per_row = PAGE / edge;
    let i = cell % MAX_CELLS;
    ((i % per_row) * edge, (i / per_row) * edge)
}

const NONE: i64 = i64::MIN;
/// Stamp of a cell being written; never evicted.
const PENDING: u64 = u64::MAX;

#[derive(Clone, Copy, Debug)]
struct Page {
    class: Option<Class>,
    used: u16,
}

enum Victim {
    Cell(u32),
    Page(u32),
}

pub struct Pool {
    /// Bumped when the cache is thrown away (only in the comparison mode
    /// that rebuilds it on a class change).
    pub generation: u64,
    pages: Vec<Page>,
    owner: Vec<(i64, bool)>,
    /// `frame * 4 + priority` when last needed; the smallest is evicted first.
    stamp: Vec<u64>,
    /// Free cells per class. Checked when taken, since a page may have been
    /// handed to another class meanwhile.
    free: [Vec<u32>; 3],
    empty: Vec<u32>,
    map: HashMap<(i64, bool, Class), Resident>,
    /// Replacement cells currently being uploaded for stale entries while the
    /// old stale entry remains drawable in `map`.
    revalidating: HashMap<(i64, bool, Class), u32>,
    /// Per-id invalidation counter to reject obsolete in-flight uploads.
    id_gen: HashMap<i64, u64>,
    /// Pending cells whose owner was invalidated mid-upload; freed on `finish`.
    discard_pending: HashSet<u32>,
}

impl Pool {
    pub fn new(pages: u32, generation: u64) -> Pool {
        let cells = (pages * MAX_CELLS) as usize;
        Pool {
            generation,
            pages: vec![Page { class: None, used: 0 }; pages as usize],
            owner: vec![(NONE, false); cells],
            stamp: vec![0; cells],
            free: [Vec::new(), Vec::new(), Vec::new()],
            empty: (0..pages).rev().collect(),
            map: HashMap::with_capacity(cells),
            revalidating: HashMap::new(),
            id_gen: HashMap::new(),
            discard_pending: HashSet::new(),
        }
    }

    pub fn page_count(&self) -> u32 {
        self.pages.len() as u32
    }

    /// Thumbnails held (ready or being written).
    pub fn len(&self) -> usize {
        self.map.len() + self.revalidating.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty() && self.revalidating.is_empty()
    }

    /// Current per-id invalidation generation.
    pub fn id_generation(&self, id: i64) -> u64 {
        self.id_gen.get(&id).copied().unwrap_or(0)
    }

    /// Pages given to each class, and empty pages.
    pub fn pages_by_class(&self) -> ([u32; 3], u32) {
        let mut by = [0; 3];
        let mut empty = 0;
        for p in &self.pages {
            match p.class {
                Some(c) if p.used > 0 => by[c as usize] += 1,
                _ => empty += 1,
            }
        }
        (by, empty)
    }

    pub fn get(&self, id: i64, class: Class) -> Option<Resident> {
        self.get_variant(id, class, false)
    }

    pub fn get_variant(&self, id: i64, class: Class, original: bool) -> Option<Resident> {
        self.map.get(&(id, original, class)).copied()
    }

    /// Whether `id` has a non-stale cell of `class` (ready or uploading).
    /// Stale slots remain drawable via `best` / `best_variant`, but return
    /// `false` here so the renderer queues a fresh fetch.
    pub fn has(&self, id: i64, class: Class) -> bool {
        self.has_variant(id, class, false)
    }

    pub fn has_variant(&self, id: i64, class: Class, original: bool) -> bool {
        let key = (id, original, class);
        self.revalidating.contains_key(&key) || self.map.get(&key).is_some_and(|r| !r.stale)
    }

    /// Whether `(id, original, class)` is currently marked stale in the cache.
    pub fn is_stale_variant(&self, id: i64, class: Class, original: bool) -> bool {
        self.map.get(&(id, original, class)).is_some_and(|r| r.stale)
    }

    /// The best ready thumbnail of `id` for `class`: that class if present,
    /// else the nearest other class, larger first. The flag says whether it
    /// is the wanted class.
    pub fn best(&self, id: i64, class: Class) -> Option<(Resident, Class, bool)> {
        self.best_variant(id, class, false)
    }

    /// Like [`Self::best`], selecting either the current (`original == false`)
    /// or untouched original (`original == true`) variant.
    pub fn best_variant(&self, id: i64, class: Class, original: bool) -> Option<(Resident, Class, bool)> {
        let ready = |c: Class| self.map.get(&(id, original, c)).filter(|r| r.ready).copied();
        if let Some(r) = ready(class) {
            return Some((r, class, true));
        }
        let order: &[Class] = match class {
            0 => &[1, 2],
            1 => &[0, 2],
            _ => &[1, 0],
        };
        order.iter().find_map(|&c| ready(c).map(|r| (r, c, false)))
    }

    /// Marks a ready thumbnail as needed at `stamp`.
    pub fn touch(&mut self, id: i64, class: Class, stamp: u64) {
        self.touch_variant(id, class, false, stamp);
    }

    pub fn touch_variant(&mut self, id: i64, class: Class, original: bool, stamp: u64) {
        if let Some(r) = self.map.get(&(id, original, class))
            && r.ready
        {
            let s = &mut self.stamp[r.cell as usize];
            *s = (*s).max(stamp);
        }
    }

    /// Reserves a cell of `class` for `id`. Evicts the least recently needed
    /// cell (or a whole page of another class), but never one needed at
    /// `stamp` or later, and never one being written.
    pub fn claim(&mut self, id: i64, class: Class, stamp: u64) -> Option<u32> {
        self.claim_variant(id, class, false, stamp)
    }

    pub fn claim_variant(&mut self, id: i64, class: Class, original: bool, stamp: u64) -> Option<u32> {
        let key = (id, original, class);
        if self.revalidating.contains_key(&key) {
            return None;
        }
        let existing_stale = match self.map.get(&key).copied() {
            Some(r) if !r.stale => return None,
            Some(r) => Some(r),
            None => None,
        };
        let alloc = match self.take_free(class) {
            Some(c) => Some(c),
            None => match self.empty.pop() {
                Some(p) => Some(self.assign(p, class)),
                None => self.evict_for(class, stamp),
            },
        };
        if let Some(old) = existing_stale {
            if let Some(new_cell) = alloc {
                let page = (new_cell / MAX_CELLS) as usize;
                self.owner[new_cell as usize] = (id, original);
                self.stamp[new_cell as usize] = PENDING;
                self.pages[page].used += 1;
                self.revalidating.insert(key, new_cell);
                return Some(new_cell);
            }
            // Cache is 100% pinned at `stamp`: fall back to updating the stale
            // cell in place so revalidation cannot stall indefinitely.
            if old.ready && self.pages[(old.cell / MAX_CELLS) as usize].class == Some(class) {
                self.stamp[old.cell as usize] = PENDING;
                self.map.insert(key, Resident { cell: old.cell, w: 0, h: 0, ready: false, stale: false });
                return Some(old.cell);
            }
            return None;
        }
        let cell = alloc?;
        let page = (cell / MAX_CELLS) as usize;
        self.owner[cell as usize] = (id, original);
        self.stamp[cell as usize] = PENDING;
        self.pages[page].used += 1;
        self.map.insert(key, Resident { cell, w: 0, h: 0, ready: false, stale: false });
        Some(cell)
    }

    /// Like [`Self::claim_variant`], refusing if `id` was invalidated again
    /// since `expected_id_gen` was observed.
    pub fn claim_variant_checked(
        &mut self,
        id: i64,
        class: Class,
        original: bool,
        stamp: u64,
        expected_id_gen: u64,
    ) -> Option<u32> {
        if self.id_generation(id) != expected_id_gen {
            return None;
        }
        self.claim_variant(id, class, original, stamp)
    }

    /// Marks a claimed cell drawable. False if the cell was lost meanwhile
    /// (the cache was rebuilt or the id was invalidated mid-upload).
    #[allow(clippy::too_many_arguments)]
    pub fn finish(&mut self, id: i64, class: Class, cell: u32, w: u32, h: u32, generation: u64, stamp: u64) -> bool {
        self.finish_variant(id, class, false, cell, w, h, generation, stamp)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_variant(
        &mut self,
        id: i64,
        class: Class,
        original: bool,
        cell: u32,
        w: u32,
        h: u32,
        generation: u64,
        stamp: u64,
    ) -> bool {
        let page = (cell / MAX_CELLS) as usize;
        if generation != self.generation
            || self.owner.get(cell as usize) != Some(&(id, original))
            || self.pages.get(page).and_then(|p| p.class) != Some(class)
        {
            return false;
        }
        let key = (id, original, class);
        if self.discard_pending.remove(&cell) {
            if self.revalidating.get(&key) == Some(&cell) {
                self.revalidating.remove(&key);
            }
            self.release_cell(cell, class);
            return false;
        }
        if self.revalidating.get(&key) == Some(&cell) {
            self.revalidating.remove(&key);
        }
        self.stamp[cell as usize] = stamp;
        if let Some(prev) = self.map.insert(
            key,
            Resident { cell, w: w as u16, h: h as u16, ready: true, stale: false },
        ) && prev.cell != cell
        {
            self.release_cell(prev.cell, class);
        }
        // Evict any remaining stale size classes for `(id, original)` now that
        // the fresh thumbnail is ready so stale resolutions never linger.
        for other_class in 0..3u8 {
            if other_class == class {
                continue;
            }
            if self.map.get(&(id, original, other_class)).is_some_and(|r| r.stale)
                && let Some(r) = self.map.remove(&(id, original, other_class))
            {
                if self.stamp[r.cell as usize] == PENDING {
                    self.discard_pending.insert(r.cell);
                } else {
                    self.release_cell(r.cell, other_class);
                }
            }
        }
        true
    }

    fn release_cell(&mut self, cell: u32, class: Class) {
        let page = (cell / MAX_CELLS) as usize;
        self.owner[cell as usize] = (NONE, false);
        self.stamp[cell as usize] = 0;
        self.pages[page].used -= 1;
        self.free[class as usize].push(cell);
    }

    /// Marks all cached variants for `id` as stale so the previous GPU
    /// thumbnails stay drawable while fresh uploads are fetched in the
    /// background (stale-while-revalidate). Any in-flight upload not yet ready
    /// is discarded so stale pixels never overwrite newer edits.
    /// Returns every unique item id currently resident or revalidating in the pool.
    pub fn all_ids(&self) -> Vec<i64> {
        let mut seen = HashSet::with_capacity(self.map.len());
        let mut ids = Vec::with_capacity(self.map.len());
        for &(id, _, _) in self.map.keys().chain(self.revalidating.keys()) {
            if seen.insert(id) {
                ids.push(id);
            }
        }
        ids
    }

    /// Marks every cached slot for `id` (both original and edited, all size classes)
    /// stale so the renderer keeps drawing the old pixels while fetching fresh ones.
    pub fn mark_stale(&mut self, id: i64) {
        let g = self.id_gen.entry(id).or_insert(0);
        *g = g.wrapping_add(1);
        for original in [false, true] {
            for class in 0..3u8 {
                let key = (id, original, class);
                if let Some(pending_cell) = self.revalidating.remove(&key) {
                    self.discard_pending.insert(pending_cell);
                }
                if let Some(r) = self.map.get_mut(&key) {
                    if r.ready {
                        r.stale = true;
                    } else if let Some(unready) = self.map.remove(&key) {
                        if self.stamp[unready.cell as usize] == PENDING {
                            self.discard_pending.insert(unready.cell);
                        } else {
                            self.release_cell(unready.cell, class);
                        }
                    }
                }
            }
        }
    }

    /// Removes any stale cached slots for `(id, original)` (e.g., when a
    /// fresh fetch finds no thumbnail after an edited thumb was removed).
    pub fn clear_stale_variant(&mut self, id: i64, original: bool) {
        for class in 0..3u8 {
            let key = (id, original, class);
            if self.map.get(&key).is_some_and(|r| r.stale)
                && let Some(r) = self.map.remove(&key)
            {
                if self.stamp[r.cell as usize] == PENDING {
                    self.discard_pending.insert(r.cell);
                } else {
                    self.release_cell(r.cell, class);
                }
            }
        }
    }

    /// Evicts all cached size classes for `id` (both edited and original variants)
    /// so freshly rendered thumbnails reload cleanly.
    pub fn evict_id(&mut self, id: i64) {
        let g = self.id_gen.entry(id).or_insert(0);
        *g = g.wrapping_add(1);
        for original in [false, true] {
            for class in 0..3u8 {
                let key = (id, original, class);
                if let Some(pending_cell) = self.revalidating.remove(&key) {
                    self.discard_pending.insert(pending_cell);
                }
                if let Some(r) = self.map.remove(&key) {
                    let cell = r.cell;
                    if self.stamp[cell as usize] == PENDING {
                        self.discard_pending.insert(cell);
                    } else {
                        self.release_cell(cell, class);
                    }
                }
            }
        }
    }

    fn take_free(&mut self, class: Class) -> Option<u32> {
        while let Some(c) = self.free[class as usize].pop() {
            if self.pages[(c / MAX_CELLS) as usize].class == Some(class) && self.owner[c as usize].0 == NONE {
                return Some(c);
            }
        }
        None
    }

    /// Gives page `p` (empty) to `class`; returns its first cell and frees the rest.
    fn assign(&mut self, p: u32, class: Class) -> u32 {
        self.pages[p as usize] = Page { class: Some(class), used: 0 };
        let n = cells_per_page(class);
        for i in (1..n).rev() {
            self.free[class as usize].push(p * MAX_CELLS + i);
        }
        p * MAX_CELLS
    }

    fn evict_cell(&mut self, cell: u32) {
        let page = (cell / MAX_CELLS) as usize;
        let (owner, original) = self.owner[cell as usize];
        if owner == NONE {
            return;
        }
        if let Some(class) = self.pages[page].class {
            self.map.remove(&(owner, original, class));
        }
        self.owner[cell as usize] = (NONE, false);
        self.stamp[cell as usize] = 0;
        self.pages[page].used -= 1;
    }

    fn evict_for(&mut self, class: Class, stamp: u64) -> Option<u32> {
        let mut best: Option<(u64, Victim)> = None;
        for (p, page) in self.pages.iter().enumerate() {
            let p = p as u32;
            let base = (p * MAX_CELLS) as usize;
            match page.class {
                Some(c) if c == class => {
                    for i in 0..cells_per_page(c) as usize {
                        let s = self.stamp[base + i];
                        if self.owner[base + i].0 != NONE && s != PENDING && best.as_ref().is_none_or(|(b, _)| s < *b) {
                            best = Some((s, Victim::Cell((base + i) as u32)));
                        }
                    }
                }
                other => {
                    let n = other.map(cells_per_page).unwrap_or(0) as usize;
                    let mut newest = 0u64;
                    for i in 0..n {
                        if self.owner[base + i].0 != NONE {
                            newest = newest.max(self.stamp[base + i]);
                        }
                    }
                    if newest != PENDING && best.as_ref().is_none_or(|(b, _)| newest < *b) {
                        best = Some((newest, Victim::Page(p)));
                    }
                }
            }
        }
        let (oldest, victim) = best?;
        if oldest >= stamp {
            return None;
        }
        Some(match victim {
            Victim::Cell(c) => {
                self.evict_cell(c);
                c
            }
            Victim::Page(p) => {
                let n = self.pages[p as usize].class.map(cells_per_page).unwrap_or(0);
                for i in 0..n {
                    self.evict_cell(p * MAX_CELLS + i);
                }
                self.assign(p, class)
            }
        })
    }
}

/// The texture side: one `Rgba8UnormSrgb` array of [`PAGE`]² layers, and the
/// pool that hands out its cells.
pub struct Cache {
    pub pool: Pool,
    pub texture: wgpu::Texture,
    /// The class new thumbnails are cut to.
    pub class: Class,
}

impl Cache {
    /// Makes the array and zero-fills every page at once.
    ///
    /// The fill is not cosmetic. wgpu zero-fills a texture lazily: the
    /// first `Queue::submit` that samples it initialises the pages not yet
    /// written. On wgpu 30 that path takes a lock that `Queue::write_texture`
    /// on a loader thread also takes, in the other order, and the two
    /// deadlocked (seen in the bench: the main thread in
    /// `initialize_texture_memory`, every loader in `write_texture`). Clearing
    /// each page with a render pass here marks the whole array initialised,
    /// so no lazy fill ever runs while loaders upload. It also puts the
    /// 256 MB fill at creation instead of on the first frame.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, budget_mb: u32, class: Class, generation: u64) -> Cache {
        let per_page = (PAGE as u64) * (PAGE as u64) * 4;
        let pages = ((budget_mb as u64 * 1024 * 1024 / per_page) as u32).clamp(2, device.limits().max_texture_array_layers);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("thumbnail pages"),
            size: wgpu::Extent3d { width: PAGE, height: PAGE, depth_or_array_layers: pages },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("clear thumbnail pages") });
        for layer in 0..pages {
            let view = texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: layer,
                array_layer_count: Some(1),
                ..Default::default()
            });
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
        }
        queue.submit([encoder.finish()]);
        Cache { pool: Pool::new(pages, generation), texture, class }
    }

    pub fn bytes(&self) -> u64 {
        (PAGE as u64) * (PAGE as u64) * 4 * self.pool.page_count() as u64
    }
}

/// Writes `w × h` RGBA pixels into a cell.
pub fn write(queue: &wgpu::Queue, texture: &wgpu::Texture, page: u32, origin: (u32, u32), w: u32, h: u32, rgba: &[u8]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x: origin.0, y: origin.1, z: page },
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(pool: &mut Pool, ids: std::ops::Range<i64>, class: Class, stamp: u64) {
        for id in ids {
            let cell = pool.claim(id, class, stamp).unwrap_or_else(|| panic!("claim {id}"));
            assert!(pool.finish(id, class, cell, 10, 10, pool.generation, stamp));
        }
    }

    #[test]
    fn class_choice_with_hysteresis() {
        assert_eq!(class_for(100.0, None), 2);
        assert_eq!(class_for(128.0, None), 2);
        assert_eq!(class_for(129.0, None), 1);
        assert_eq!(class_for(300.0, None), 0);
        // Shrinking from 256 px cells: kept down to 0.8 × 128 px.
        assert_eq!(class_for(120.0, Some(1)), 1);
        assert_eq!(class_for(103.0, Some(1)), 1);
        assert_eq!(class_for(102.0, Some(1)), 2);
        // Kept from 512 down to 0.8 × 256.
        assert_eq!(class_for(210.0, Some(0)), 0);
        assert_eq!(class_for(200.0, Some(0)), 1);
        // Growing always switches at once: never softer than needed.
        assert_eq!(class_for(129.0, Some(2)), 1);
        assert_eq!(class_for(257.0, Some(1)), 0);
    }

    #[test]
    fn cells_tile_the_page() {
        let mut seen = std::collections::HashSet::new();
        for i in 0..16 {
            let (x, y) = cell_origin(3 * 16 + i, 2);
            assert!(x < 512 && y < 512 && x % 128 == 0 && y % 128 == 0);
            assert!(seen.insert((x, y)));
        }
        assert_eq!(cell_origin(5 * 16 + 3, 1), (256, 256));
        assert_eq!(cell_origin(5 * 16, 0), (0, 0));
    }

    #[test]
    fn fills_then_evicts_least_recently_needed_never_on_screen() {
        let mut pool = Pool::new(2, 0);
        // 2 pages × 4 cells of 256 px.
        fill(&mut pool, 0..8, 1, 10);
        assert_eq!(pool.len(), 8);
        // Everything was needed at 10: a claim at stamp 10 must not evict.
        assert_eq!(pool.claim(100, 1, 10), None);
        // Touch all but id 3 later; id 3 goes first.
        for id in (0..8).filter(|i| *i != 3) {
            pool.touch(id, 1, 20);
        }
        let cell = pool.claim(100, 1, 21).unwrap();
        assert!(!pool.has(3, 1));
        assert!(pool.has(100, 1) && pool.get(100, 1).is_some_and(|r| !r.ready));
        // Being written: never evicted, even when it is the oldest.
        assert_eq!(pool.claim(101, 1, 1000).map(|c| c == cell), Some(false));
        assert!(pool.has(100, 1));
        assert!(pool.finish(100, 1, cell, 200, 133, 0, 30));
        assert_eq!(pool.get(100, 1).map(|r| (r.w, r.h, r.ready)), Some((200, 133, true)));
    }

    #[test]
    fn a_size_change_takes_old_pages_over_and_keeps_old_thumbnails_drawable() {
        let mut pool = Pool::new(4, 0);
        // 4 pages of 128 px cells: 64 thumbnails.
        fill(&mut pool, 0..64, 2, 5);
        assert_eq!(pool.pages_by_class(), ([0, 0, 4], 0));
        // Now 256 px is wanted: the 128 px versions still draw meanwhile.
        assert_eq!(pool.best(7, 1).map(|(_, c, exact)| (c, exact)), Some((2, false)));
        // Ids 0..16 sit on page 0 (claimed first, cells 0..16). Keep the
        // others on screen; the first 256 px claim takes page 0 whole.
        for id in 16..64 {
            pool.touch(id, 2, 50);
        }
        fill(&mut pool, 1000..1004, 1, 51);
        assert_eq!(pool.pages_by_class(), ([0, 1, 3], 0));
        assert!((0..16).all(|id| !pool.has(id, 2)));
        assert!((16..64).all(|id| pool.has(id, 2)));
        // Pages still on screen at the current stamp are not taken.
        assert_eq!(pool.claim(2000, 1, 50), None);
        // The exact class wins once it is there.
        let cell = pool.claim(20, 1, 60).unwrap();
        assert!(pool.finish(20, 1, cell, 1, 1, 0, 60));
        assert_eq!(pool.best(20, 1).map(|(_, c, exact)| (c, exact)), Some((1, true)));
        assert_eq!(pool.best(20, 0).map(|(_, c, _)| c), Some(1));
    }

    #[test]
    fn stale_entries_are_lost_on_rebuild() {
        let mut pool = Pool::new(2, 0);
        let cell = pool.claim(1, 0, 1).unwrap();
        let mut rebuilt = Pool::new(2, 1);
        assert!(!rebuilt.finish(1, 0, cell, 1, 1, 0, 1));
        assert!(pool.finish(1, 0, cell, 1, 1, 0, 1));
        assert_eq!(pool.claim(1, 0, 1), None);
    }

    #[test]
    fn fifty_thousand_claims_keep_the_books_straight() {
        let mut pool = Pool::new(8, 0);
        let mut stamp = 1u64;
        for n in 0..50_000i64 {
            stamp += 1;
            let class = [2, 1, 0, 2, 2, 1][(n / 997 % 6) as usize];
            if let Some(cell) = pool.claim(n, class, stamp) {
                assert!(pool.finish(n, class, cell, 8, 8, 0, stamp));
            }
            let (by, empty) = pool.pages_by_class();
            assert_eq!(by.iter().sum::<u32>() + empty, 8);
            let capacity: usize = (0..3).map(|c| by[c] as usize * cells_per_page(c as u8) as usize).sum();
            assert!(pool.len() <= capacity);
        }
    }

    #[test]
    fn mark_stale_keeps_best_drawable_until_fresh_revalidation_swaps() {
        let mut pool = Pool::new(2, 0);
        // Upload id 1 in class 2 and class 1.
        let c2 = pool.claim(1, 2, 10).expect("claim class 2");
        assert!(pool.finish(1, 2, c2, 100, 75, 0, 10));
        let c1 = pool.claim(1, 1, 11).expect("claim class 1");
        assert!(pool.finish(1, 1, c1, 200, 150, 0, 11));
        assert!(pool.has(1, 1));
        assert_eq!(pool.id_generation(1), 0);

        // Invalidate: stale slots remain drawable via `best`, but `has` returns false.
        pool.mark_stale(1);
        assert_eq!(pool.id_generation(1), 1);
        assert!(!pool.has(1, 1));
        assert!(!pool.has(1, 2));
        assert!(pool.is_stale_variant(1, 1, false));
        let (best_before, best_cls, exact) = pool.best(1, 1).expect("stale slot stays drawable");
        assert_eq!((best_before.cell, best_cls, exact, best_before.ready, best_before.stale), (c1, 1, true, true, true));

        // Outdated generation claim is rejected.
        assert_eq!(pool.claim_variant_checked(1, 1, false, 20, 0), None);

        // Current generation claims a separate cell so old stale pixels remain
        // drawable during texture upload.
        let c_fresh = pool.claim_variant_checked(1, 1, false, 20, 1).expect("claim fresh");
        assert_ne!(c_fresh, c1);
        assert!(pool.has(1, 1));
        assert_eq!(pool.claim_variant_checked(1, 1, false, 20, 1), None);
        assert_eq!(pool.best(1, 1).map(|(r, _, _)| r.cell), Some(c1));

        // Finishing swaps atomically, clears `stale`, frees old c1 and stale class 2.
        assert!(pool.finish(1, 1, c_fresh, 180, 180, 0, 20));
        let (best_after, _, _) = pool.best(1, 1).expect("fresh slot");
        assert_eq!(
            (best_after.cell, best_after.w, best_after.h, best_after.ready, best_after.stale),
            (c_fresh, 180, 180, true, false)
        );
        assert!(!pool.is_stale_variant(1, 1, false));
        assert_eq!(pool.get(1, 2), None);
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn reinvalidated_mid_upload_discards_older_upload_and_preserves_stale_slot() {
        let mut pool = Pool::new(2, 0);
        let c0 = pool.claim(1, 1, 5).expect("claim v0");
        assert!(pool.finish(1, 1, c0, 120, 90, 0, 5));

        pool.mark_stale(1);
        let c1 = pool.claim_variant_checked(1, 1, false, 10, 1).expect("claim v1");

        // Second invalidation arrives before v1 finishes uploading.
        pool.mark_stale(1);
        assert_eq!(pool.id_generation(1), 2);
        assert_eq!(pool.best(1, 1).map(|(r, _, _)| (r.cell, r.stale)), Some((c0, true)));

        let c2 = pool.claim_variant_checked(1, 1, false, 11, 2).expect("claim v2");
        assert_ne!(c2, c1);
        assert_ne!(c2, c0);

        // v1 finishing late is discarded cleanly without disturbing c0 or c2.
        assert!(!pool.finish(1, 1, c1, 100, 100, 0, 10));
        assert_eq!(pool.best(1, 1).map(|(r, _, _)| r.cell), Some(c0));

        // v2 commits cleanly.
        assert!(pool.finish(1, 1, c2, 160, 160, 0, 11));
        assert_eq!(pool.best(1, 1).map(|(r, _, _)| (r.cell, r.w, r.h, r.stale)), Some((c2, 160, 160, false)));
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn full_cache_revalidation_falls_back_in_place_and_clear_stale_removes_missing() {
        let mut pool = Pool::new(1, 0);
        // Class 0 has 1 cell per page; fill 100% of the pool at stamp 10.
        let c0 = pool.claim(1, 0, 10).expect("claim");
        assert!(pool.finish(1, 0, c0, 400, 300, 0, 10));

        pool.mark_stale(1);
        // No spare cell at stamp 10 -> reuses c0 in place rather than stalling.
        let c_reuse = pool.claim_variant_checked(1, 0, false, 10, 1).expect("in-place reuse");
        assert_eq!(c_reuse, c0);
        assert!(pool.finish(1, 0, c_reuse, 400, 400, 0, 10));
        assert_eq!(pool.best(1, 0).map(|(r, _, _)| (r.w, r.h, r.stale)), Some((400, 400, false)));

        // When source disappears after mark_stale, clear_stale_variant removes it cleanly.
        pool.mark_stale(1);
        pool.clear_stale_variant(1, false);
        assert_eq!(pool.best(1, 0), None);
        assert!(pool.is_empty());
    }
}
