# 10 — LightCraft's GPU develop pipeline: depend, vendor, or ignore?

Researched and measured 2026-12-12 on the M2 Max (32 GB, Metal, macOS 27.2). **Mac-only evidence.**
Every image was synthetic and generated in memory. LightCraft was cloned at `a040d7490` (2026-12-12,
v0.22.0 nightly), with craft-libs at the pinned revisions. LightCraft's RAW decoder was judged
separately: we decode with LibRaw (`spikes/raw-engines` in the RAW comparison worktree).

## 1. Summary

**Recommendation: vendor specific parts and borrow the method. Do not depend on the pipeline.**

- **Why not depend on it:**
  - **Its look is Lightroom's.** LightCraft is a Lightroom Classic clone. Its edit model, slider meanings and 18 process versions are fitted to Lightroom.
  - **Its layout clashes with our design rules.** It keeps whole frames in f32 buffers and has no tiles. It computes every stage at output resolution and draws an 8-bit display texture.
  - **It costs memory.** A 100 MP render peaks at 5.1 GB of device buffers, against our 3 GB bar.
  - **It pulls in a lot.** The GPU crate alone needs 242 crates, LightCraft's own RAW decoders among them.
- **What is worth taking:** noise reduction, heal/remove, the blur kernels, film grain and the warp coverage mask. They come as WGSL + Rust pairs with tests.
- **The method is the best part:**
  - a CPU oracle with CPU/GPU agreement tests (max 1 LSB measured);
  - a frozen-process rule;
  - a ladder of fallbacks when the GPU fails.

## 2. What it is

| | |
|---|---|
| Project | `storytold/lightcraft`, "a Lightroom Classic 15.5 / Lightroom 9.6" alternative, stage **alpha** (its ROADMAP: beta ~340–600 agent-hours away) |
| Licence | **MIT OR Apache-2.0**, not Apache-2.0 alone as our plan says. `crates/segment` (SAM 3 port) is Apache-2.0 only. craft-libs is MIT OR Apache-2.0 too. |
| NOTICE | ArtCraft names and logos are trademarks and not licensed. Third-party files are listed in `assets/ATTRIBUTION.md`. Vendored files keep their headers. Under Apache-2.0 we would carry their NOTICE lines; under MIT, the copyright and licence text. |
| Age and pace | First commit 2026-09-30. 8,205 commits from 327 authors, 370 of them by "Claude" plus a merge bot. 5,318 commits in October, 1,833 in November, 1,012 in December so far. |
| Pace of the two crates that matter | `gpu` and `pipeline`: 661 commits in total, 164 in the last 30 days, from 31 authors. |
| Size | About 202k lines of Rust (their count, 2026-10-10). `pipeline` 23k lines, `gpu` 15k, WGSL 4.5k. |
| Distribution | Git only. It depends on five craft-libs revisions by git rev, so it cannot be on crates.io. Inferred from the manifests; not checked online. |
| wgpu / egui | **wgpu 30.0.1** (ours: 30.0.2, the same major). egui 0.37 and winit from storytold's own forks. `lightcraft-gpu` has no egui dependency; `cargo xtask layers` enforces that. |
| Shaders | 28 WGSL files, but **only 12 are the develop pipeline** (about 2,900 lines): `blur`, `common`, `finish` (1,033 lines), `gauss`, `geom`, `hist`, `map`, `mask`, `nrcj`, `present`, `resize`, `spot`. The other 16 are BM3D denoise (5), face models (2), the AI-denoise network (2) and SAM 3 (7). |

## 3. How the pipeline works

**Input and output.**
- The input is a scene-linear Rec.2020 `Rgb32f`, already EXIF-oriented, at any size.
- The output is display-encoded 8-bit RGBA with 8×8 Bayer dither, plus a histogram.
- The GPU can also write `F32Hdr`. 16-bit and linear-float exports render on the CPU only.

**Stage order** (`crates/pipeline/src/lib.rs`):
1. **Geometry:** orientation, lens (distortion, CA, vignetting), perspective, crop and straighten. One resample to the output size, then defringe.
2. **Scene-linear:** white balance, noise reduction, exposure (a gain), dehaze, the highlights/shadows base, texture, clarity, masks.
3. **Tone map:** filmic on luminance. From process V18, Whites and the curves run here in "Lightroom's" curve stage.
4. **Colour:** mixer, Point Color, vibrance and saturation, B&W, grading in OkLCh.
5. **Display:** gamut map, encode, vignette, grain.

**Precision.** f32 everywhere. Images are storage buffers (`array<f32>`, interleaved RGB, the CPU's layout), not textures. No f16, no hardware sampling, no mips.

**Local contrast.** No local Laplacian is used in the edit pipeline. `docs/architecture.md` says there is one; the code has none.
- **Highlights/Shadows:** a fast guided filter of log luminance. σ is 1.5 % of the long edge and ε 0.35 EV². From V2 it runs on a median-cleaned plane, from V8 on a "detail-free" one.
- **Clarity:** a fast guided filter, σ 1.2 % of the long edge, **ε 0.8 EV²**.
- **Texture:** a Gaussian at 0.18 % of the long edge.
- **For comparison:** our spike uses ε 0.05 stops².
- craft-libs has a CPU fast local Laplacian (Aubry 2014, `crates/develop/src/camera_raw/local_tone.rs`, 658 lines), but only for its Camera Raw filter.

**Resolution.** Every stage runs at output resolution, with spatial radii set as fractions of the long edge. A fit view therefore filters a downscaled image. Section 4.5 measures what that does.

**Tiling and big images.** There are no tiles.
- A frame over `min(max_storage_buffer_binding_size, max_buffer_size)` renders on the CPU. Their docs say that is "60 MP+ on most desktop adapters".
- On this Mac a 100 MP frame fits (section 4.4).
- The per-pixel dispatch runs in bands of about 4 MP, but only to keep submissions short (Windows TDR).

**Caching.** `GpuStages` mirrors the CPU's `StageCache`:
- keys are the source identity plus geometry, `lin_key` (white balance and noise reduction), and the σ of each plane;
- slider *amounts* (clarity, highlights, shadows) are not in the plane keys, so a drag on them reruns only the per-pixel `finish` pass. Our spike does the same;
- a 2 GB buffer pool recycles dropped buffers.

**CPU reference and parity.**
- `lightcraft-pipeline` is the oracle. The GPU is a hand-written WGSL port ("keep in step with it").
- They share parameter planning (`plan`, `FinishParams`) and exact tables (tone, sRGB and curve LUTs, resample taps, OkLab matrices), which are generated or uploaded from the CPU values.
- `tests/it/equivalence.rs` holds 8-bit renders to mean |Δ| < 0.5 LSB and max |Δ| ≤ 3 LSB.

**Versioning.**
- Every photo records a `ProcessVersion`; V1 to V18 exist today, with 9, 11 and 12 unused.
- The rule: a change of look ships as a new process, V1 is frozen, and bug fixes land in place.
- CPU and GPU branch on the version in the same places.

**Display.**
- On-screen drafts can render straight into an `Rgba8Unorm` texture on the window's device, with no readback. `adopt_window_device` takes a wgpu `Device` and `Queue`.
- The settled render, thumbnails and exports are read back to the CPU.
- The HDR window path lives in the app, not in this crate.

**Robustness.**
- Error scopes per render, and short submissions.
- A cleared output buffer, checked for pixels that were never written and for an all-black result.
- CPU fallback per render or for the whole process.
- A crash-sentinel file, off by default in the crate: without `set_init_marker` it writes nothing.
- Process-wide globals: one device, statics, `LIGHTCRAFT_*` environment switches.

## 4. What we measured

**Method.**
- **The harness:** an example in the clone, `crates/gpu/examples/mirume_bench.rs`. It drives `lightcraft_gpu::try_render` and the CPU `render` headless, on generated images.
- **The debug target:** six panels, 0.18 = mid grey:
  - a linear ramp;
  - a −10…+4 stop wedge;
  - a zone plate;
  - hue and saturation ramps;
  - a +4-stop window with a cross bar;
  - noise.
- **Edges and gratings:** two step edges (5.6 and 1.5 stops), sine gratings and a full-frame ramp.
- **GPU cost per pass, the n-copies method:** a 10-line, environment-gated patch to `render.rs` repeats the spatial planes and the per-pixel stage n times. `LIGHTCRAFT_PROFILE=1` waits after each stage, and the cost per copy is (t₉ − t₁)/8, minimum of 3 runs.
- **Wall times** include the readback of the 8-bit result and the histogram, as the API returns them.

### 4.1 Their tests

| Suite | Result |
|---|---|
| `lightcraft-gpu --test it` | 38 passed, 2 ignored, 55 s. **452 CPU/GPU comparisons:** 376 at max 1 LSB, 27 bit-identical, the HDR-float ones ≤0.21 steps. Worst mean 0.0008 LSB. |
| `lightcraft-pipeline` | 385 passed, 3 ignored. |

The suite never needed the GPU fallback on the M2 Max. They report the same bounds on an M4 Pro, an AMD 8060S under Linux, lavapipe and WARP (their docs; not checked by us).

### 4.2 CPU/GPU agreement on our debug target (24 MP source)

| Output | Edits (6 each) | Mean \|Δ\| | Max \|Δ\| | Share > 1 LSB |
|---|---|---|---|---|
| 2604×1736 | neutral, typical, clarity +100, HL −100/SH +100, contrast +60/sat +40, dehaze +50/texture +50 | ≤0.00012 LSB | 1 | 0 % |
| 6000×4000 | the same | ≤0.00026 LSB | 1 | 0 % |

### 4.3 Banding and halos

**Banding** (a full-frame linear ramp at 6000×4000, 8-bit; means over 8-pixel blocks, one dither period, in the bright half):

| Edit | Residual from a smooth fit | An undithered staircase would leave | Decreasing steps |
|---|---|---|---|
| neutral | 0.042 LSB | 0.50 LSB | 0 |
| contrast +60, clarity +60 | 0.043 LSB | 0.51 LSB | 0 |
| shadows +100, exposure −1 | 0.042 LSB | 0.50 LSB | 0 |

CPU and GPU agree to the digit. There is no banding: f32 throughout, and dither at the 8-bit step.

**Halos** (CPU reference, which the GPU matches within 1 LSB; linear float output at 6000×4000). The halo is the log2 deviation from the neutral render near the edge, beyond the far plateau. "Reach" is how far from the edge it stays above 0.05 stops, in % of the long edge.

Detail gain of clarity, measured on a ±0.1-stop sine: **+25 → 1.21×, +50 → 1.42×, +100 → 1.85×**, the same at periods of 0.5 % and 2 % of the long edge.

| Edge | Edit | Dark side | Bright side |
|---|---|---|---|
| 5.6 stops (0.015 \| 0.72) | clarity +50 | −0.12 (1.1 %) | +0.18 (1.6 %) |
| | clarity +100 | −0.25 (2.0 %) | +0.36 (2.5 %) |
| | highlights −100 | 0 | +0.15 (1.3 %) |
| | shadows +100 | −0.07 (0.3 %) | 0 |
| | texture +100 | −0.77 (0.4 %) | +0.47 (0.4 %) |
| 1.5 stops (0.10 \| 0.28) | clarity +100 | −0.43 (2.7 %) | +0.44 (2.7 %) |
| | highlights −100 | −0.09 (0.7 %) | +0.25 (2.7 %) |

The same edges in a 1-D model of **our spike's base** (self-guided filter on log2 luminance, radius 2.2 % of the long edge), at the same detail gain of 1.85×:

| Edge | Our ε 0.05 | Model with ε 0.35 | Model with ε 0.8 (LightCraft's clarity ε) |
|---|---|---|---|
| 5.6 stops | ±0.04 (none over 0.05) | ±0.23 (1.6 %) | ±0.42 (2.7 %) |
| 1.5 stops | ±0.10 (0.6 %) | ±0.33 (2.6 %) | ±0.44 (2.9 %) |

The model with ε 0.8 reproduces LightCraft's measured 0.43 stops. **The halo comes from the tuning, not the filter.** A large ε is how Lightroom-style clarity also lifts mid-contrast texture, which our spike's ε 0.05 barely touched. It is a choice of look, and we should make it ourselves.

### 4.4 Speed and memory

**24 MP source** (6000×4000). The fit view is 2604×1736. All renders use the `typical` edit: exposure, contrast, highlights/shadows, clarity, texture.

| Scenario | Wall time |
|---|---|
| View, first render (upload of 288 MB included) | 90 ms |
| View drag: exposure, clarity amount or highlights amount (warm) | **3.4 ms** median |
| View drag: white balance (reruns the planes) | 10.7 ms median |
| Full size, exposure drag (warm) | 11.4 ms |
| Export, uncached | GPU 138 ms; CPU reference 509 ms |
| Device buffers | 0.6 GB at the view; 1.1 GB at full size |

| Pass (n-copies, GPU) | 2604×1736 | 6000×4000 |
|---|---|---|
| Per-pixel `finish` | 0.92 ms | 4.6 ms |
| Spatial planes (HL/SH base, clarity, texture) | 6.1 ms | 47 ms |

**100 MP source** (11648×8736, 101.8 MP). The fit view is 2315×1736.

| Scenario | Wall time |
|---|---|
| View, first render (1.2 GB f32 upload) | 269 ms |
| View drag: exposure, clarity amount or highlights amount | **2.9–3.4 ms** median |
| View drag: white balance | **8.1 ms** median |
| Full size, exposure drag (warm) | 63 ms |
| Export, uncached | GPU 629 ms; CPU reference 2.2 s |
| Device buffers | 1.45 GB at the view (mostly the f32 source); **3.9 GB held and 5.1 GB peak** at full size |

| Pass (n-copies, GPU) | 2315×1736 | 11648×8736 |
|---|---|---|
| Per-pixel `finish` | 0.77 ms | ~19 ms |
| Spatial planes | 5.4 ms | ~370 ms. Nine copies ran out of memory headroom: 3.6 s per copy; three copies ran at 360–430 ms each. |

**Against our edit spike** (`spikes/edit`, the same Mac, a 100 MP synthetic target):

| | LightCraft | Our spike |
|---|---|---|
| Pointwise pass, fit view (~4–5 MP) | 0.77–0.92 ms GPU; 3.0–3.4 ms wall with readback | 0.39 ms |
| Pointwise pass, 101.8 MP | ~19 ms GPU | 4.1 ms (30 tiles) |
| Local-contrast rebuild | planes at view size 5.4 ms; at full size ~370 ms | radius 0.72 ms, white balance 5.9 ms (proxy with full-resolution moments) |
| White-balance drag, 100 MP fit view | 8.1 ms median wall | latency p95 8.26 ms |
| Memory, 100 MP | 1.45 GB at the view, 5.1 GB peak at full size | 1.45–2.04 GB |
| Halo at ~1.85× detail gain, 5.6-stop edge | −0.25 / +0.36 stops | ±0.04 (1-D model) |
| CPU/GPU parity | max 1 LSB, built and tested | not built yet |

Its fit-view drags are as fast as ours, because everything runs at view size. The costs show at full size and in memory, and in how well the preview matches the export (next section).

### 4.5 Does the preview match the export?

The test renders the same edit at 1500×1000 and at 6000×4000, the latter box-averaged 4×4. It compares *the edit's own effect* (edit minus neutral) at both scales, in stops, inside each panel.

| Edit | Ramp / wedge (p99) | Zone plate p50 / p99 | Noise p50 / p99 | Window p99 / max |
|---|---|---|---|---|
| clarity +100 | 0.02 | **0.50 / 0.72** | 0.07 / 0.14 | 0.19 / 0.60 |
| HL −100, SH +100 | ≤0.005 | 0.20 / 0.23 | 0.02 / 0.05 | 0.46 / 1.47 |
| texture +100 | ≤0.001 | 0.34 / 0.55 | 0.09 / 0.18 | 1.28 / 1.48 |

- **Smooth content:** the preview matches the export.
- **Fine detail and hard edges:** clarity in the preview misses up to 0.7 stops on the zone plate. This is the trap our spike found: a base computed from a downscaled image sees less texture. Our design keeps the proxy base within 0.003 stops (p99) of a full-resolution base.

## 5. How it fits our design rules

| Rule (plan, section 2) | LightCraft | Fit |
|---|---|---|
| 1. Every action is a command | Yes, in its engine layer (L4), not in the crates we would take | idea only |
| 2. GPU results stay on the GPU | Drafts render to a device texture and the histogram is counted on the device. The settled render, thumbnails and exports read back; dehaze reads the airlight back mid-render. | partly |
| 3. Cache every stage by its inputs | Yes: per-stage keys, and amounts outside the plane keys | **yes** |
| 4. 256² copy-on-write tiles | No tiles; whole-frame f32 buffers; over the buffer limit it renders on the CPU | **no** |
| 5. One parameter struct per filter, GPU/CPU parity ≤1/255 in CI | Shared planning, tables and `FinishParams`; bound 3 LSB, measured max 1 LSB | **yes** (the best part) |
| 6. Versioned processing | V1–V18, with a clear rule. But the versions describe *its* look. | yes, as a method |
| 7. Show in stages | In its app (embedded JPEG, then the render; neighbours prefetched), not in the crate | idea only |
| 8. Uploads off the main thread | Renders run on worker threads | yes |
| 9. Read-only by construction | The crate writes no file unless the crash marker is set | yes |
| Working space: scene-linear Rec.2020 | Yes, f32 | yes |
| Float/EDR surface | The draft texture is `Rgba8Unorm` | **no** |
| Memory ≤3 GB at 100 MP (M4 pass) | 3.9 GB held, 5.1 GB peak | **no** |
| Fit, 100 % and export look alike | Detail-dependent tools drift by up to 0.7 stops | **no** |

## 6. Options, with what each saves and costs

The savings below are rough estimates, not measurements.

| Option | Saves | Costs |
|---|---|---|
| **Depend on `lightcraft-gpu` + `lightcraft-pipeline`** (git dependency) | Most of M4's tool breadth at once, with CPU/GPU parity already done. | **Its look and edit model become ours.** Our Swift-era edits (M3 upgrade) do not map onto it: it has no layers, LOG curves, monochrome tools or frequency separation, and its 18 processes mean Lightroom fits. **It brings 242 crates,** their RAW decoders included. **It has globals and one process-wide device.** **It moves fast:** 164 commits a month in these two crates, on five craft-libs git revisions. **We would still have to add** tiles, a float display path and a full-resolution-faithful preview base, inside someone else's fast-moving crate. When it moves to wgpu 31, we move with it. |
| **Fork the whole pipeline** | The same breadth, at our own pace | All of the above, and we would maintain about 40k lines written to fit Lightroom. Merging upstream stops quickly. |
| **Vendor named parts** (recommended) | The algorithm, its CPU twin and its tests per part. A guess: 2–4 weeks for noise reduction, 2–3 for heal/remove, about 1 week each for grain, blur and median, and the warp mask. | Each part must be re-laid from interleaved f32 buffers onto our tiles. Its parameters (fractions of the long edge, LightCraft's process branches) must be mapped to ours. A guess: 2–5 days per part. Keep the file headers and add their notice to our attributions. |
| **Borrow ideas only** | The test and failure method, for free | Nothing, beyond writing it ourselves |
| **Ignore** | — | We would redo work that is done, with tests, under a permissive licence |

**The parts to vendor:**
1. **Noise reduction.** Joint colour NR (`gpu/src/wgsl/nrcj.wgsl`, `pipeline/src/nrc_joint.rs` with craft-libs `NrcParams`; their `docs/nr-color-joint.md`). BM3D luminance denoise (`gpu/src/bm3d.rs`, `wgsl/bm3d_*.wgsl`, `crates/denoise-core`). We have nothing here yet; Swift used `CINoiseReduction`.
2. **Heal and Remove.** The pinned heal (`pipeline/src/spots/pinned.rs`, `wgsl/spot.wgsl`, their `docs/heal-pinned.md`) and `crates/inpaint` (PatchMatch and membrane fill, itself ported from PhotoCraft under MIT OR Apache-2.0).
3. **Blur toolkit.** `wgsl/blur.wgsl` and `gauss.wgsl`:
   - box passes whose work per pixel is bounded at any radius, because horizontal passes run as vertical passes on a transposed image (their measurement on an Intel iGPU: 2.5 s → 0.12 s at σ 120);
   - tiled separable medians, bit-exact with the CPU;
   - the device histogram (`hist.wgsl`).
4. **Film grain.** The crystal model (`pipeline/src/crystal.rs`, their `docs/grain.md`). It is resolution-independent: a preview's grain is the export's, box-downscaled.
5. **Warp coverage.** `Warp::block_coverage`: an interval-arithmetic mask that decides lens and perspective edges exactly as the f64 CPU path does.
6. **Reference only.** The craft-libs CPU fast local Laplacian (`camera_raw/local_tone.rs`), as an oracle for our M4 clarity.

**The ideas to borrow:**
- **The equivalence suite:** fixed bounds, every tool as a case, every orientation, windows of the frame, cached against fresh renders, and skip logging when no GPU is present.
- **The process-version rule:** a new look is a new process, V1 is frozen, bug fixes land in place.
- **Tables generated from the CPU:** LUTs and matrices built from the CPU's values and uploaded or written into the WGSL prelude, so both sides use the same numbers.
- **The failure ladder:**
  - per-render error scopes;
  - short submissions;
  - a cleared output checked for unwritten pixels and an all-black result;
  - CPU fallback, per render or for the whole process;
  - device-loss handling.
- **Buffer recycling:** reuse dropped buffers of the same size. Fresh 100–300 MB buffers cost as much as the passes.

## 7. Risks of the recommended route

- **Licence hygiene.** MIT OR Apache-2.0 is permissive, but each vendored file must keep its notice. `crates/segment` is Apache-2.0 only and we do not need it. The ArtCraft names and logos stay out.
- **Code written by agents at speed.** Its quality gates are strong: clippy deny-lists, parity tests and CI on several GPUs. Even so, review each vendored part as our own code and run it against our CPU twin.
- **Our own tuning.** Taking their ε, σ and process constants would import Lightroom's look by the back door. We take algorithms and tests, and set our constants on our own targets (eps and radius defaults still need real photographs: ask first).

## 8. Reproduce

```sh
export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR=$PWD/build/lightcraft-target LIGHTCRAFT_NO_PREFS=1
cd build/lightcraft
cargo test -p lightcraft-gpu --release --locked --test it -- --test-threads=1
cargo test -p lightcraft-pipeline --release --locked
cargo build -p lightcraft-gpu --release --locked --example mirume_bench
B=$CARGO_TARGET_DIR/release/examples/mirume_bench
$B parity 6000 4000; $B halo 6000 4000; $B banding 6000 4000; $B scale 6000 4000
$B timing 6000 4000 2800 1736; $B timing 11648 8736 2800 1736
# n-copies: per-stage times; run once with n = 1 and once with n = 9, cost per copy = (t9 - t1) / 8
LIGHTCRAFT_PROFILE=1 MIRUME_REPEAT_FINISH=9 MIRUME_REPEAT_PREPARE=9 $B profile 11648 8736 2800 1736
```

`build/lightcraft` (the clone, with the example and the patch), `build/lightcraft-target` and
`build/lightcraft-results` (raw outputs) are listed in `SAFE-TO-DELETE.txt`.
