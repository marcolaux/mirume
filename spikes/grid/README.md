# Grid spike: 300,000 thumbnails on wgpu

A toolkit-independent thumbnail grid (`grid-engine`) in a plain window
(`grid-host`), measured with a scripted benchmark on a synthetic library of
300,000 items. No real picture is read: `make-library` draws every thumbnail
from a seed.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release
B=../../build/spike-target/release
$B/make-library --out ../../build/grid-library --items 300000     # ~80 s, 15 GB
$B/grid-host --library ../../build/grid-library                   # try it
$B/grid-host --library ../../build/grid-library --bench           # measure
```

Interactive keys: scroll, `+` / `-` tile size, `s` filmstrip, `j` random jump,
arrows step, Home / End.

Benchmark options: `--upload worker|main`, `--decoder turbo|zune`,
`--threads N`, `--budget-mb N`, `--tile PT`, `--sdr-surface`, `--screen hdr|sdr|keep`.

## What is in it

- **`make-library`:** 300,000 items in shoots spread over five years (1,267
  days), 72% landscape, 23% portrait, 5% square, some video frames. Thumbnails
  are 512 px long edge, JPEG quality 80, 4:2:0, 49 KB on average, stored as
  blobs in `thumbs.sqlite` keyed by an integer id. That is the Swift app's grid
  tier (`ThumbnailTier.grid`). Each picture shows its id, so a screenshot shows
  which tile is which.
- **`grid-engine`:**
  - **Layout:** square cells in day sections, or one row for the filmstrip.
    Document coordinates are `f64`, because the document is millions of points
    long. Building a layout is O(sections). Finding what is on screen is a
    binary search plus the visible rows.
  - **Keeping the place:** an anchor (the item nearest the middle and its
    position on screen) survives every relayout until the user scrolls. This
    is the Swift grid's `placeAnchor` rule.
  - **Thumbnail cache:** a GPU texture array of 256 MB, one layer per
    thumbnail. Layers are 128, 256 or 512 px, picked from the tile size in
    pixels. The least recently needed layer is evicted first, never one on
    screen.
  - **Loader:** six threads, each with a read-only SQLite connection. Each
    reads a blob, decodes it with libjpeg-turbo (scaling during the DCT where
    that suffices) or `zune-jpeg`, scales it with `fast_image_resize`, and
    uploads it into the cache.
  - **Wanted list:** rebuilt every frame: on screen first, then 1.5 screens
    ahead in the scroll direction, then half a screen behind. Work that has not
    started is dropped when the user scrolls on.
  - **Drawing:** one instanced draw call into an `Rgba16Float`
    extended-linear surface: tiles, placeholders with the right aspect ratio,
    and section bands.
- **`grid-host`:** a winit window with our own `CAMetalLayer`, using the same
  helpers as the surface spike, plus the benchmark script in `src/bench.rs`.

## Results (2026-12-12)

M2 Max, 32 GB, built-in 120 Hz display at 2x, window 1400 × 900 pt, tile
160 pt (8 columns), `Rgba16Float` surface, Fifo. Present intervals are the
present loop's cadence, not on-glass timing. Late means longer than 1.5
frames (12.5 ms). One run per configuration.

Loader threads upload, libjpeg-turbo (`bench-worker-turbo.txt`):

| Phase | Frames | Late | Main-thread CPU per frame, p99 | Placeholders | Screen full after |
|---|---|---|---|---|---|
| Scroll 2 screens/s | 479 | 1 | 0.06 ms | 0.0% | – |
| Scroll 8 screens/s | 481 | 0 | 0.08 ms | 0.0% | – |
| Scroll 30 screens/s | 361 | 0 | 0.03 ms | 0.0% | 8 ms after it stops |
| Fling from 40 screens/s | 360 | 0 | 0.06 ms | 0.0% | 8 ms after it stops |
| 12 random jumps | 27 | 0 | 0.08 ms | 48% while filling | median 17 ms, max 33 ms |
| Zoom 96 → 128 → 220 → 320 → 160 pt | 8 | 1 | 0.02 ms | 34% while filling | median 16 ms, max 26 ms |
| Width drag (layout only) | 241 | 0 | 0.03 ms | 0.0% | – |
| Filmstrip, 20 arrow steps/s | 601 | 0 | 0.05 ms | 0.0% | – |
| Filmstrip size drag 60 → 140 pt | 236 | 3 | 0.03 ms | 1.5% | – |

Relayout and re-delivery at 300,000 items:

| Action | Time |
|---|---|
| Load 300,000 items from SQLite (4 columns, sorted) | 64 ms |
| Create the grid, first layout | 2 ms |
| Zoom relayout | under 0.1 ms |
| Scan tick: same 300,000 items re-delivered (day runs and layout) | 0.53 ms |
| Scan tick: 1,000 new items at the top | 0.56 ms |
| Filmstrip arrow step | under 0.01 ms |
| How far the middle item moved through zoom, width drag, size drag and both scan ticks | 0 pt |

For comparison, the Swift shell handover of 2026-10-16
(`docs/SHELL-PERF-HANDOVER.md`, in the repository's first commit) measured the SwiftUI filmstrip at 300,000 items with a harness that copied
`FilmstripBar`'s structure: 7.1 ms per arrow step, 70–78 ms per re-delivery,
and 65 ms per frame of a size drag. The Swift grid fetch (2,135 ms) does far
more than the 4-column query here, so it is not comparable.

### Who uploads the pixels

The first version copied each decoded thumbnail into the GPU on the main
thread. It was the only per-frame cost that grew with scroll speed. Everything
else (what is visible, instance data, the wanted list) took about 0.01 ms.

| Main-thread CPU per frame, p99 | Main thread uploads | Loader threads upload |
|---|---|---|
| Scroll 2 / 8 / 30 screens/s | 3.2 / 3.4 / 2.7 ms | 0.06 / 0.08 / 0.03 ms |
| Fling | 3.0 ms | 0.06 ms |
| Random jumps | 7.3 ms | 0.08 ms |
| Late frames, scroll 2 + 8 screens/s | 13 | 1 |
| Screen full after a jump, median | 25 ms | 17 ms |

One upload costs 0.05–0.3 ms (about 700 KB for a 512 px slot). It is cheaper
when many run back to back. Now a loader thread claims a slot under a short
lock, writes the texture through `Queue::write_texture`, and marks the slot
ready. The main thread only stamps what it needs and draws what is ready.

### Decoder

| Decode per thumbnail | libjpeg-turbo | zune-jpeg |
|---|---|---|
| Random jumps (cores busy) | 0.69 ms | 0.94 ms |
| Scroll 30 screens/s | 1.02 ms | 1.21 ms |
| Zoom to 96 pt (256 px slots) | 0.52 ms | 0.79 ms + 0.16 ms resize |

libjpeg-turbo is 25–35% faster, and it scales in the DCT, so small slots need
no separate resize. The zune run also had more late frames (17 in scroll
2 screens/s against 1). With one run each, that is not conclusive. Decode times
are about 2 ms when the loader is nearly idle (2 screens/s) and about 0.7 ms
when it is busy. That looks like the CPU clocking down at light load.

## What it shows

- **Scrolling is solved:** at 300,000 items the grid holds 120 fps with about
  0.05 ms of main-thread work per frame, at any scroll speed tried. With
  thumbnails in the cache, it shows no placeholders even at 30 screens a
  second.
- **The item count doesn't matter:** layout, zoom and re-delivery stay under
  1 ms, and the place never moves.
- **The cost is in the loader:** reading, decoding and uploading take about
  1 ms of one core per thumbnail. Six threads give 1,250 to 6,800 thumbnails a
  second.

## Not settled

- **Slot-size changes cost a late frame (17–26 ms).** It happens when the tile
  size crosses 128 or 256 px (zoom, filmstrip size drag). The relayout itself
  takes under 0.1 ms. The likely cause is the new 256 MB texture array being
  set up on first use. Fix to try: keep each size's array and switch with
  hysteresis, or one array with mip levels.
- **The first screen took 98 ms**, but only two frames were presented in that
  time. The window's first frames, not the loader, set this number.
- **Cold disk was not measured.** `thumbs.sqlite` (15 GB) was written minutes
  before and was probably in the page cache (reads 0.02–0.4 ms). A cold number
  needs `sudo purge`.
- **Not tried:**
  - Text (date headers, badges, file names), selection, hover, and thumbnails
    being generated while scrolling.
  - Wide-gamut or HDR thumbnails: the cache is 8-bit sRGB, as the Swift grid
    tier is. HDR thumbnails would need a 16-bit or BC6H cache.
  - A real window resize: the width drag only re-lays out.
  - Inside GPUI or Slint, rather than a bare window.
  - Windows and Linux.
- **Memory is a choice:** 256 MB of GPU memory holds 256 thumbnails at 512 px,
  or 1,024 at 256 px. Compressed textures (BC7 or ASTC) would hold four times
  as many, but they need an encode step.
