# Spike: our own HDR surface under toolkit chrome

Run 2026-12-12 on a MacBook Pro (M2 Max, macOS 27.2). Question: can the viewer be
its own native GPU surface (16-bit float, extended range) with the UI toolkit's
chrome drawn over it? Tried with GPUI 0.3.0 and Slint 1.19.1, and in a second
round (same day, evening) also with egui 0.38, in two ways. All four hosts
were then measured side by side; see "Toolkit comparison" below.

**macOS only.** Windows and Linux were not run; what is said about them comes
from reading the toolkits' source (see each host's `NOTES.md`).

## Layout

| Crate | What it is |
|---|---|
| `probe-engine` | UI-independent engine on wgpu 31.0.1. Takes a `CAMetalLayer`, renders a 44.8 MP float "photo" with pan and zoom, presents from its own thread, records frame times. |
| `host-bare` | Baseline: the surface in a plain winit window, no toolkit. |
| `host-gpui` | GPUI window (toolbar, sidebar, moving panel, status strip) with the surface hosted through `NativeView`. |
| `host-slint` | The same in Slint (Skia renderer), with the surface as a subview ordered below Slint's layer. |
| `host-egui` | The same in eframe 0.38 (egui on wgpu 30), with the same layer trick as Slint. egui leaves the centre unpainted, and our surface sits below it. |
| `host-egui-direct` | No layer stacking at all. We own the window, the device and one `Rgba16Float` swapchain, all on wgpu 30. Each frame the photo is drawn into it, then egui's chrome is composited on top. egui renders the chrome into a cached 8-bit texture, and only when the chrome changes. Everything runs on the main thread. |
| `run-matrix.py`, `summarise.py` | Run every scenario × host, interleaved, and print medians. |

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release
B=../../build/spike-target/release
$B/host-gpui  --screen hdr --seconds 12 --warmup 3   # or --screen sdr
$B/host-slint --screen hdr --seconds 12 --warmup 3
# --still-chrome   chrome does not animate
# --no-surface     toolkit alone
# --sdr-surface    8-bit sRGB surface instead of float
```

Each run prints one `RESULT {...}` line.

## Results

Surface in every run: `Rgba16Float`, `ExtendedSrgbLinear`, Metal, Fifo.
Intervals are the time between presents on the engine's thread, not measured
on-glass times.

Dell UP3216Q, 60 Hz, 1180×824 px surface, 12 s, run one at a time:

| Host | Surface fps | p50 ms | p95 ms | p99 ms | max ms | Late frames | Chrome fps |
|---|---|---|---|---|---|---|---|
| bare (1400×868) | 59.9 | 16.66 | 17.25 | 17.61 | 18.52 | 0 / 723 | — |
| GPUI, panel animating | 59.9 | 16.66 | 17.23 | 17.46 | 18.66 | 0 / 715 | 60.0 |
| GPUI, chrome still | 60.0 | 16.67 | 17.86 | 19.89 | 26.89 | 1 / 731 | 0 |
| GPUI alone | — | — | — | — | — | — | 60.0 |
| Slint, panel animating | 59.9 | 16.67 | 18.88 | 20.90 | 28.65 | 2 / 719 | 60.0 |
| Slint, chrome still | 59.9 | 16.67 | 19.37 | 22.75 | 31.34 | 4 / 723 | 0 |
| Slint alone | — | — | — | — | — | — | 59.9 |

Built-in XDR display, 120 Hz, 2x scale, 2360×1648 px surface (bare: 2800×1736),
12 s, run one at a time:

| Host | Surface fps | p50 ms | p95 ms | p99 ms | max ms | Late frames | Chrome fps |
|---|---|---|---|---|---|---|---|
| bare | 119.9 | 8.33 | 10.71 | 12.32 | 16.43 | 13 / 1438 | — |
| GPUI, panel animating | 119.9 | 8.34 | 9.39 | 11.22 | 16.69 | 7 / 1416 | 60.0 |
| GPUI, chrome still | 119.8 | 8.34 | 8.55 | 9.59 | 16.85 | 3 / 1447 | 0 |
| GPUI alone | — | — | — | — | — | — | 60.0 |
| Slint, panel animating | 119.3 | 8.33 | 8.65 | 9.40 | 29.03 | 4 / 1432 | 60.0 |
| Slint, chrome still | 119.8 | 8.31 | 9.56 | 10.10 | 21.72 | 2 / 1442 | 0 |
| Slint alone | — | — | — | — | — | — | 60.0 |

## What it shows

- **Both toolkits can host the surface under their chrome on macOS.** Window
  captures show a translucent panel and a status strip over the image in both.
- **GPUI does it with a documented API** (`NativeView`). No private calls.
- **Slint does it with a workaround.** Our view is a subview of winit's content
  view with its layer pushed below Slint's by `zPosition = -1`. That depends on
  how Slint's Skia renderer and winit arrange their layers, which is not a
  public contract. With Slint's FemtoVG (OpenGL) renderer the chrome over the
  surface disappears.
- **Neither toolkit slows the surface.** The engine presents from its own
  thread and holds 120 fps on the 120 Hz panel and 60 fps on the 60 Hz monitor
  under both toolkits, with fewer late frames than the bare baseline.
- **The chrome itself ran at 60 fps on the 120 Hz panel, in both toolkits**,
  with or without our surface. Both pace themselves with the view's
  `CADisplayLink`, and neither asks macOS for a frame-rate range on macOS
  (GPUI 0.3.0 not at all; Slint 1.19.1 only on iOS). But a plain AppKit test
  (`build/spike-results/dltest.swift`) also got about 60 ticks per second on
  this panel, even when it requested 120, so the limit came from macOS in this
  setup and cannot be pinned on the toolkits. A 60 Hz external monitor was the
  main display during the runs; retest with it unplugged.
- **Late frames in the baseline** (about 1 % at 120 Hz) come from the engine's
  present loop (wgpu Fifo), not from a toolkit. A display link would fix it.

## Not shown

- **HDR lighting up.** The layer is configured for it in every host
  (`wantsExtendedDynamicRangeContent`, `RGBA16Float`, extended linear sRGB), but
  this Mac reported an EDR headroom of 1.0 throughout, also for a plain Metal
  reference program written in Swift without wgpu, on both test rounds. So the system granted no
  headroom to anything during the test, and whether brighter-than-white reaches
  the panel was not confirmed.
- **Chrome at 120 fps.** Answered by the second round: egui's chrome ran at
  120 fps on the same panel, with the same external monitor attached. So the
  60 fps cap comes from how GPUI and Slint pace themselves, not from macOS.
- **Windows and Linux.** From the source: GPUI needs a patch on Windows, our own
  subsurface code on Wayland, and has no route on X11. Slint needs a second
  swap chain on the same window on Windows (untested idea) and a subsurface on
  Wayland.
- Real mouse and keyboard input over the surface, drag-resizing, several
  windows, long runs.

## Toolkit comparison: GPUI, Slint, egui (2026-12-12, evening)

**Setup:**
- `run-matrix.py --reps 3 --seconds 10 --warmup 3`, with the hosts
  interleaved. Round 3 was cut short, and one extra round of the two
  surface-with-chrome scenarios filled the gap. Every cell is the median of 2–3
  runs (`build/spike-results/toolkit/combined.jsonl`, `summary.md`).
- Built-in 120 Hz panel; the Dell UP3216Q was attached and was the main display.
- GPU utilisation with nothing of ours running: 0.1–1.7 %.

**Hosts:**
- `egui` is eframe at its natural rate.
- `egui60` is the same, capped at 60 fps so it can be compared with GPUI and
  Slint, which pace themselves to 60.
- `direct` is `host-egui-direct`.

**Workloads:**
- **idle:** a still window.
- **light:** toolbar, sidebar and status bar, plus one moving panel.
- **heavy:** light plus an inspector redrawn every frame, with 16 animated
  sliders and a live 256-bar histogram. That is a worst case: a real app
  redraws only what changes.
- **surface-…:** the same, over our 44.8 MP float surface presenting at 120 fps.

### Chrome alone

"ms/frame" is main-thread CPU time per chrome frame, the toolkit's own cost.

| Host | Idle main CPU | Idle memory | Light: fps, ms/frame | Heavy: fps, ms/frame | Heavy: process CPU | GPU (light, no surface) | Window shown after |
|---|---|---|---|---|---|---|---|
| GPUI | 0.03 % | **77 MB** | 60, 0.32 ms | 60, 0.93 ms | 7.4 % | 1.6 % | **0.17–0.19 s** |
| Slint | 0.05 % | 94 MB | 60, 0.36 ms | 60, **1.88 ms** | 14.3 % | 1.4 % | 0.30–0.37 s |
| egui | 0.02 % | 97 MB | **120**, 0.27 ms | **120**, 0.68 ms | 14.3 % | **18.6 %** | 0.22–0.24 s |
| egui60 | — | — | 55, 0.44 ms | 55, 0.71 ms | 6.9 % | 1.6 % | 0.21–0.22 s |
| direct | 0.02 % | 529 MB\* | 120, 0.37 ms | 120, 0.49 ms | 11.0 % | 21.8 % | 0.14–0.17 s |

\* `direct` allocates the 8192×5464 float photo even with `--no-surface`. That
is an artefact of the spike, not egui.

### Over our surface

| Host | Light: chrome fps, ms/frame | Heavy: chrome fps, ms/frame | Surface fps, single runs | Late surface frames per 10 s, single runs |
|---|---|---|---|---|
| GPUI | 60, 0.34 ms | 60, 1.06 ms | 113–120 | 1–69 |
| Slint | 60, 0.45 ms | 60, **3.00 ms** | 112–120 | 0–75 |
| egui | 120, 0.37 ms | 117, 1.05 ms | 114–120 | 0–65 |
| egui60 | 55, 0.53 ms | 55, 1.13 ms | 111–120 | 0–94 |
| direct | 118, 0.53 ms | 115, 1.09 ms | 109–120 | 0–112 |

Late frames are noisy: every host had runs with none and runs with 65–112, and
the bare baseline had none in both runs. They do not separate the toolkits.
`direct`, which draws the photo on the main thread, had the worst single run
(112).

### What the comparison shows

1. **Idle is free in all three.** Main-thread CPU is 0.02–0.05 %, with no
   frames drawn. egui's "redraw every frame" is only true while something
   moves; when nothing changes it draws nothing.
2. **Per frame, GPUI and egui cost the same, and Slint costs 2–3× more under
   load.** A worst-case animated inspector costs 0.7–1.1 ms per frame in GPUI
   and egui, against 1.9–3.0 ms in Slint. Light chrome is 0.3–0.5 ms everywhere.
3. **Only egui used the 120 Hz panel.** GPUI and Slint stayed at 60 fps; egui
   ran at 120. At 120 fps egui costs more per second (CPU about 2×, and GPU
   utilisation 19 % against 1.6 % when capped), because it redraws the whole
   window each frame. Capped at 60 it costs the same as GPUI. So the frame
   rate is a setting we control, not a limit.
4. **GPUI is the leanest:** 77 MB at idle and the window on screen after
   0.17 s. Slint is the slowest to start (0.3–0.37 s).
5. **The surface barely cares which toolkit is on top.** Our presenting
   thread held 115–120 fps (median) under every host. Single runs dipped to
   109–113 fps under all of them.
6. **`direct` works, and it is the only layout with no platform-specific
   compositing.** One device, one swapchain and one window carry the same
   architecture to Windows and Linux. Its pacing still needs work: the photo
   should be drawn on a render thread, as the other hosts do, so the main
   thread only runs egui and submits.
