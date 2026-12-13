# `mirume-grid`

The M1 thumbnail grid: day-sectioned grid and filmstrip over hundreds of
thousands of items, drawn with one instanced wgpu draw from a paged thumbnail
texture cache that loader threads fill directly. Grown out of `spikes/grid`,
ported back to the workspace's wgpu 30. Engine only: no app or UI wiring yet.

## Shape

Two halves, so all the logic runs and is tested without a GPU, and the main
thread never touches one:

- **`GridModel`** (main/input thread, pure Rust): items in display order
  (`SortOrder::NewestFirst` / `OldestFirst`), `Layout` with day sections
  (`Mode::Grid`) or one row (`Mode::Strip`) in `f64` points, the sticky
  anchor that keeps the user's place through zoom, width resize, mode switch
  and scan re-deliveries, hit-testing, `Selection` (single, Shift range,
  ⌘ toggle, header click selects a day, remap by `(key, id)` on
  re-delivery) and keyboard navigation (`Nav`: ← → ↑ ↓ Home End PageUp
  PageDown, column-keeping across sections). `publish()` hands the render
  thread an immutable `View` through a `ViewSlot` only when something changed.
- **`GridRenderer` / `GridLayer`** (render thread, wgpu 30): `GridLayer`
  implements `mirume_gpu::Layer` (`prepare` / `draw` / `animating`). One
  instanced draw into the `Rgba16Float` extended-linear surface: tiles,
  aspect-matched placeholders, selection and focus rings, day header bands.
  `animating()` is true while the view changed or thumbnails for what is on
  screen are still arriving, so an idle grid draws nothing.
- **Thumbnail cache** (`cache.rs`): one `Rgba8UnormSrgb` texture array of
  512 × 512 pages (budget 256 MB by default), each page cut for one size class
  (1 × 512, 4 × 256 or 16 × 128 px cells). The class follows the slot size in
  pixels with 0.8× hysteresis. LRU by frame stamp; nothing drawn this frame
  and nothing being uploaded is evicted. Pages move between classes one at a
  time, and a thumbnail of another class is drawn as a stand-in while the
  sharp one loads, so a slot-size change neither reallocates the array nor
  shows holes.
- **Loader** (`loader.rs`): N threads (default 6), each with its own
  `ThumbnailReader`. The renderer sends a wanted list each frame (on-screen
  first, then 1.5 screens ahead and 0.5 behind). Threads read, decode
  (`zune-jpeg` by default, `libjpeg-turbo` with `--features turbojpeg` using
  DCT scaling), resize (`fast_image_resize`), claim a cell and upload with
  `Queue::write_texture` themselves. Ids without a thumbnail, or with one that
  does not decode, go on a failed list. Their placeholder is final and does
  not keep the grid animating.

## Data interface

The grid depends only on `mirume-core` and `mirume-gpu`, not on `db` or
`ingest`.

```rust
pub struct Item {
    pub id: i64,        // stable file id; also the thumbnail key
    pub key: i64,       // sort key: modification date, Unix seconds
    pub day: i32,       // day number for sections (`day_number(key, utc_offset)`)
    pub aspect: f32,    // width / height; 0 or non-finite = unknown (drawn square)
    pub kind: MediaKind,
}

pub trait ThumbnailSource: Send + Sync {
    /// One reader per loader thread.
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError>;
}
pub trait ThumbnailReader: Send {
    /// Encoded JPEG bytes for `id` into `out`; Ok(false) if there is none.
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError>;
}
```

Items arrive already sorted by `(key, id)` in the given order
(`GridModel::new(items, order, params, scale)`, `set_items` on each scan
delivery). Shipped sources:

- `SqliteThumbnails::open(path)` reads the spike's `thumbs.sqlite`
  (`SELECT data FROM thumbnail WHERE file_id = ?1`), read-only, one
  connection per reader. `with_query(path, sql)` takes another schema's query.
  Its `rusqlite` (0.44, bundled) must stay the same version as `mirume-db`'s
  (`libsqlite3-sys` links `sqlite3` once per build).
- `MemoryThumbnails` for tests.

For the UI layer the model answers on the main thread: `hit(x, y)`,
`click(x, y, mods)`, `navigate(nav, mods)`, `focus()`, `selected_ids()`, and
`visible_headers(|day, rect| …)` for drawing the date labels (the grid draws
header bands, not text).

## Tests

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -p mirume-grid                       # zune decoder
cargo test -p mirume-grid --features turbojpeg  # needs libjpeg-turbo via pkg-config
cargo clippy -p mirume-grid --all-targets
```

- 37 unit tests, no GPU: layout and hit-testing, sticky anchor through zoom,
  resize, mode switch and re-delivery, selection (single, range, toggle,
  remap), navigation across sections in both modes, cache allocation,
  eviction and hysteresis, the SQLite source, WGSL validation (naga) and the
  vertex layout.
- 2 headless GPU tests (`tests/render.rs`, skipped when no adapter):
  1. Draws a real thumbnail, a placeholder for a garbage blob, a placeholder
     for a missing id, and rings. Checks the pixels, then that the grid goes
     idle once both holes are known to be final.
  2. A 4 s stress run: 20,000 items, 6 loader threads, a 64 MB cache, the
     tile size cycling through all three classes, and submits interleaved
     with uploads. A watchdog fails it on a hang.

Windows and Linux compile checks run without a C cross toolchain: bundled
SQLite's C build is stubbed, which `cargo check` allows because it never links.

```sh
crates/grid/tools/check-cross.sh   # both targets; uses tools/fake-ar.sh
```

The same applies to `mirume-db`. CI on native Windows and Linux runners needs
none of this.

## Two concurrency bugs found and fixed

- **Deadlock in wgpu 30 between `Queue::submit` and `Queue::write_texture`.**
  wgpu zero-fills a texture lazily, on the first submit that uses it. That
  path takes a texture lock exclusively while loader threads hold or wait on
  it inside `write_texture`. A bench run froze at 0% CPU (sampled: main thread
  in `initialize_texture_memory`, all six loaders parked in `write_texture`).
  Fix: `Cache::new` clears every page with a render pass once, at creation,
  so nothing is left to lazily initialise. Without the clear the stress test
  hung 5 of 5 times; with it, it passes every time.
- **A lost final frame.** `prepare` read the loader's upload count after
  building the frame, and a thumbnail that turned out to be missing bumped no
  counter. A thumbnail landing mid-prepare was marked seen but never drawn,
  and a hole becoming final never triggered the frame that drops its
  placeholder. The faster turbojpeg decoder made the first GPU test fail on
  this. Fix: the loader counts every request that settles (uploaded or
  failed) after its result is visible. `prepare` snapshots that count before
  reading the cache, and `animating()` asks for one more frame if it moved.

## Running the host and the bench

`examples/grid_host` is a winit window with the grid, a 120 Hz-aware surface
setup and the spike's scripted bench, plus phases for the slot-size fix.
It wants the synthetic library from `spikes/grid/make-library`
(`build/grid-library`: 301,000 items, `library.sqlite` + `thumbs.sqlite`).

```sh
cargo run --release -p mirume-grid --features turbojpeg --example grid_host -- \
  --library build/grid-library                       # interactive
cargo run --release -p mirume-grid --features turbojpeg --example grid_host -- \
  --library build/grid-library --bench --decoder turbo --cache pages --label pages-turbo-1
```

Options: `--decoder zune|turbo`, `--threads N`, `--budget-mb N`,
`--tile PT`, `--cache pages|rebuild` (`rebuild` is the spike's
drop-everything-on-class-change behaviour, kept for comparison),
`--sdr-surface`, `--select-demo`. The window opens on the display with the
highest scale and refresh and prints its window number for
`screencapture -x -o -l <n>`. Run benches on mains power with Low Power
Mode off and the display awake. Low Power Mode or a dimmed display drops the
panel to 60 Hz, and every frame then counts as late.

## Benchmark results (2026-12-12, Mac-only evidence)

M2 Max, 32 GB, built-in 120 Hz display at 2×, window 1400 × 900 pt, tile 160 pt, `Rgba16Float` extended-linear surface, `PresentMode::Fifo`, 6 loader threads, 256 MB cache, 301,000 synthetic items (1,267 day sections) from `build/grid-library`. Mac-only evidence; runs ran under background load averages of 5.4–18.4. Late = present interval > 12.5 ms (1.5 frames at 120 Hz). Raw logs live in `build/grid-results/`. These runs predate the two concurrency fixes above; neither touches the hot path (one clears the cache once at creation, the other can add one extra frame when a thumbnail settles), but they should be rerun.

### Paged cache with `libjpeg-turbo` (`pages-turbo-1` / `pages-turbo-2`)

| Phase | FPS | Present p99 (ms) | Late | Main-thread `model` p99 (ms) | Render `prepare` p99 (ms) | Placeholders | Stale | Screen full (p50 / max ms) |
|---|---|---|---|---|---|---|---|---|
| Open at top | 31–33 | 9.0–9.6 | 0 | 0.001 | 0.98–1.03 | 38.2–38.9% | 0.0% | 91–95 |
| Scroll 2 screens/s | 109–112 | 15.7–28.1 | 39–42 | 0.004–0.007 | 0.42–0.46 | 0.0% | 0.0% | – |
| Scroll 8 screens/s | 112–116 | 15.4–15.8 | 25–33 | 0.005–0.006 | 0.43–0.49 | 0.0% | 0.0% | – |
| Scroll 30 screens/s | 119.7–120.0 | 9.5–11.5 | 0–1 | 0.001 | 0.05–0.06 | 0.0% | 0.0% | 7–8 after stop |
| Fling from 40 screens/s | 111–113 | 15.7–28.2 | 20–30 | 0.005–0.007 | 0.40–0.50 | 0.0% | 0.0% | 8–9 after stop |
| 12 random jumps | 115–120 | 9.6–17.2 | 0–1 | 0.002 | 0.30–1.09 | 46.2–48.6% while filling | 0.0% | **16.6–17.0** / 25.4–27.1 |
| Zoom 96 → 128 → 220 → 320 → 160 pt | 117–123 | 9.1–10.7 | 0 | 0.011–0.020 | 0.05–0.08 | 7.3–8.9% | 20.6–22.3% | 8.3–9.2 / 24.2–24.3 |
| Zoom across classes 120 → 140 → 60 → 70 → 120 pt | 118–121 | 9.0–16.7 | 0–1 | 0.007 | 0.11–0.19 | 5.6–5.9% | 21.5–25.2% | 9.1–9.4 (sharp p50 16 ms) |
| Grid size drag 50 ↔ 150 pt | 113 | 15.5–15.8 | 24–25 | 0.030–0.031 | 0.57–0.60 | **0.0%** | 3.9–4.3% | 7.4–9.2 (sharp p50 41–46 ms) |
| Width resize (layout only) | 110–113 | 15.5–16.8 | 16–21 | 0.031 | 0.42–0.46 | 0.0% | 0.0% | 7.1–9.1 |
| Filmstrip, 20 arrow steps/s | 115–117 | 15.4–15.9 | 18–26 | 0.004 | 0.37 | 0.0% | 0.0% | 7.2–7.8 |
| Filmstrip size drag 60 ↔ 140 pt | 113–114 | 15.3–15.7 | 12–14 | 0.011–0.015 | 0.32–0.35 | 0.0% | 0.3–0.5% | 8.0–8.2 |

One-off layout/model operations at 301,000 items:
- Load 301,000 items from SQLite: 69–79 ms; model + renderer init: 2.0–2.1 ms (90 ms on cold GPU shader cache).
- `set_items` (selection remap, day runs, layout) for 300k items / +1,000 new items at top: **0.30–0.79 ms**.
- Middle-item drift through every zoom, class crossing, size drag, width drag, scan tick and filmstrip drag: **0.00 pt**.

### Paged cache vs spike's rebuild-per-class (`pages-turbo-1..2` vs `rebuild-turbo-1..2`)

| Phase | Metric | `pages` | `rebuild` (spike) |
|---|---|---|---|
| Zoom 96 → 320 → 160 pt | Late frames / max interval | **0** / 9.1–10.7 ms | 1 / 17.0–17.3 ms |
| Zoom 96 → 320 → 160 pt | Placeholders / full p50 | **7.3–8.9%** / 8.3–9.2 ms | 33.8–34.9% / 17.0–17.2 ms |
| Zoom across classes | Placeholders / full p50 | **5.6–5.9%** / 9.1–9.4 ms | 42.5–42.9% / 20.9–24.2 ms |
| Grid size drag 50 ↔ 150 pt | Placeholders / full after stop | **0.0%** / 7.4–9.2 ms | 5.7–6.0% / 25.7–32.8 ms |
| Grid size drag 50 ↔ 150 pt | Max present gap | 17.6–21.7 ms | 16.6–46.7 ms |

### Decoder (`pages-turbo-1..2` vs `pages-zune-1`)

- Scroll 30 screens/s: both hold **119.7–120.0 fps** with **0.0% placeholders**.
- 12 random jumps: `turbojpeg` reaches screen full in **16.6–17.0 ms** median (max 25.4–27.1 ms); pure-Rust `zune-jpeg` takes **24.1 ms** median (max 31.6 ms) because it decodes full size before resizing. Shipping builds should enable `turbojpeg`; `zune` remains the zero-native-dependency default for CI and cross-builds.

### Against the M1 grid pass criteria

| Criterion | Result | Status |
|---|---|---|
| Display rate with no placeholders at 30 screens/s | 119.7–120.0 fps, 0.0% placeholders, 0–1 late frames | **pass** |
| Screen full ≤ 17 ms median after a jump | turbojpeg 16.6–17.0 ms (max 25–27); zune 24.1 ms | **pass with `turbojpeg`**, fail with zune |
| ≤ 0.1 ms main-thread work per frame | `model` p99 ≤ 0.031 ms in every phase; `set_items` at 300k 0.30–0.79 ms (one-off per scan delivery) | **pass** |
| Slot-size change without a late frame (spike: 17–26 ms) | 0 late frames on zoom; 50 ↔ 150 pt drag with 0.0% placeholders; class crossings 0–1 late | **fixed**; the paged cache removes the rebuild |
| 300,000 items without a hitch | single missed refreshes (~15.5 ms) at 2–8 screens/s, fling, width and size drags (16–42 per phase); render `prepare` p99 ≤ 0.6 ms | **open**, see below |

## Open

- **Missed single refreshes at light scroll.** Not explained yet. The spike
  had 0–1 late frames in the same phases, measured on a quieter machine.
  These runs had load averages of 5.4–18.4, and the rebuild mode of this
  crate shows the same pattern, so the cache is not the cause. Candidates:
  machine load, the wgpu 31 → 30 difference, and the host's surface setup
  (wgpu's own `CAMetalLayer` versus the spike's). The interleaved A/B run
  (spike host / pages / rebuild) on a quiet machine is ready
  (`build/grid-results`). The 2026-12-13 01:11 attempt is void: the panel was
  at 60 Hz, and the spike scored 238 of 240 late too.
- **Rerun the tables** after the two fixes, on mains power.
- **Real host mode.** The bench drives `prepare`/`draw` on the main thread.
  In the app, `GridLayer` runs on the render thread through
  `mirume_gpu::WindowRenderer`, with the model on the main thread. Not
  measured that way yet.
- **Date header labels** are drawn by the UI layer from
  `visible_headers`. Video badges and duration labels are not drawn.
- **Cold disk / NAS-backed thumbnail store.** All numbers are from a warm
  local `thumbs.sqlite`.
- **HDR thumbnails.** The cache is 8-bit sRGB. Fine for JPEG thumbnails,
  revisit with HDR previews.
- **Windows and Linux**: compile-checked only.
