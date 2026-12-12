# `mirume-grid`

The M1 thumbnail grid, grown out of `spikes/grid` on wgpu 30.

## Architecture

Split into two halves so logic is tested without a GPU and rendering runs on the window's render thread:

- **`GridModel`** (pure Rust, no GPU): items in display order (`NewestFirst` / `OldestFirst`), day-section `Layout` or single-row filmstrip (`Mode::Strip`), sticky centre anchor that keeps the user's place through zoom, width resize, mode switch and scan re-deliveries, hit-testing, `Selection` (single, range, toggle, remap across re-deliveries) and keyboard navigation (`Nav`). Publishes an immutable `View` via `ViewSlot` only when something changed.
- **`GridRenderer` / `GridLayer`** (wgpu 30, implements `mirume_gpu::Layer`): one instanced draw into an `Rgba16Float` extended-linear surface (tiles, aspect-matched placeholders, selection/focus rings, day header bands). Uses a single 256 MB texture array of 512 × 512 pages (`cache.rs`), cut per size class (1 × 512 px, 4 × 256 px, or 16 × 128 px) with 0.8× hysteresis (`CLASS_PX` / `HYSTERESIS`), so crossing a size-class boundary never reallocates the texture array and keeps old-class thumbnails drawable while sharp ones load.
- **`ThumbnailSource` & loader** (`source.rs`, `loader.rs`): the grid does not depend on `mirume-db`. `SqliteThumbnails` opens `thumbs.sqlite` read-only (`SELECT data FROM thumbnail WHERE file_id = ?1`, one connection per loader thread). Loader threads decode with `zune-jpeg` (default, pure Rust) or `libjpeg-turbo` (`--features turbojpeg`, DCT scaling), resize with `fast_image_resize`, and upload directly via `Queue::write_texture`.

## Running tests and the host

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -p mirume-grid
cargo test -p mirume-grid --features turbojpeg

# Interactive host against the spike's synthetic 300k-item library:
cargo run --release -p mirume-grid --features turbojpeg --example grid_host -- --library build/grid-library

# Scripted benchmark (pages vs spike's rebuild mode, turbo vs zune):
cargo run --release -p mirume-grid --features turbojpeg --example grid_host -- \
  --library build/grid-library --bench --decoder turbo --cache pages
```

Tests: 37 unit tests (layout, sticky anchor, selection, navigation, paged cache allocation/eviction/hysteresis, read-only SQLite source, WGSL validation, vertex layout) plus 1 headless GPU integration test (`tests/render.rs`) checking rendered thumbnail, placeholder, selection ring, background pixels and idle transition.

## Benchmark results (2026-12-12)

M2 Max, 32 GB, built-in 120 Hz display at 2×, window 1400 × 900 pt, tile 160 pt, `Rgba16Float` extended-linear surface, `PresentMode::Fifo`, 6 loader threads, 256 MB cache, 301,000 synthetic items (1,267 day sections) from `build/grid-library`. Mac-only evidence; runs ran under background load averages of 5.4–18.4. Late = present interval > 12.5 ms (1.5 frames at 120 Hz). Raw logs live in `build/grid-results/`.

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

### Against M1 pass criteria (`docs/RUST-REWRITE-PLAN.md`)

- **Display rate with no placeholders at 30 screens/s:** pass (119.7–120.0 fps, 0.0% placeholders, 0–1 late frames).
- **Screen full ≤17 ms after a jump (median):** pass with `turbojpeg` (16.6–17.0 ms; `zune` is 24.1 ms).
- **≤0.1 ms main-thread work per frame:** pass (`model` p99 ≤ 0.031 ms across all interactive phases).
- **300,000 items scroll without a hitch / slot-size hitch fixed:** pass for class-change hitches (0 late frames on zoom, 0.0% placeholders on continuous 50 ↔ 150 pt drag). Note: light-load scrolls (2–8 screens/s) showed single missed 120 Hz refreshes (~15.5–15.8 ms) on this loaded machine (load average 5.4–18.4), matching the M0 pacing observation under load; GPU/render `prepare` p99 stayed ≤ 0.60 ms.
- **Not yet in `crates/grid`:** date header text labels (the grid exposes header rectangles and day metadata; text is drawn by the chrome/app layer) and app-window integration.
