# Edit spike: local contrast on a 100 MP image, live

Can a wgpu edit engine drag clarity, base compression and white balance on a
100 MP image within one 120 Hz frame, with no halos? It is a version of
spike 2 in `docs/rust-research/02-gpu-colour-edit-engine.md`, made harder in
one way and easier in another:
- **Harder:** 100 MP instead of 45 MP.
- **Easier:** a guided filter only, no local Laplacian yet.

No real picture is read. `edit-engine` draws a 11648×8736 scene-linear debug
target on the GPU:
- a backlit window with a cross bar (the halo test);
- an HDR sky with a sun of 16.0;
- a zone plate;
- a −10…+4 stop wedge;
- texture and noise;
- a Siemens star with 1 px lines;
- a skin sphere;
- hue patches;
- a silhouette against a sky of 8.0;
- fog;
- RGB ramps.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release && cargo test --release      # the test validates every shader with naga
B=../../build/spike-target/release
$B/edit-host                                       # try it
$B/edit-host --quality --out ../../build/spike-results/edit/q   # PNGs, halo and accuracy numbers
$B/edit-host --bench                               # measure
```

### Keys and options

Interactive keys:

| Key | Action |
|---|---|
| `f` | Toggle fit / 100% |
| Arrows | Pan |
| `c` / `C` | Clarity |
| `x` / `X` | Base compression |
| `r` / `R` | Radius |
| `e` / `E` | Exposure |
| `b` | Toggle guided / plain blur base |

Command-line options:
- `--proxy-level N` sets the proxy size; the default is 4.
- `--mip-moments` makes the proxy take its moments from a mip, the old and wrong way.

Environment variables for experiments:
- `EDIT_MOMENTS_LEVEL=1` takes the moments from mip level 1.
- `EDIT_SINGLE_STAGE_MOMENTS=1` reduces the moments in one stage instead of two.
- `EDIT_ONLY_STEP=n` runs only step `n` of the base, to time it.
- `EDIT_RAW_TICKS=1` prints the raw timestamps.

## How it works

1. **The base is computed once, on a proxy.** The base is the smooth, edge-aware layer that local-contrast tools push against.
   - **Filter.** A self-guided filter on log2 luminance (He, Sun & Tang 2013), radius 256 source pixels, eps 0.05 stops².
   - **Proxy size.** It runs on a level-4 proxy (728×546).
   - **Moments.** The filter's input moments (mean I and mean I² per proxy pixel) come from full resolution, not from a mip. A mip averages away detail smaller than a proxy pixel, and the filter then mistakes fine texture for flat areas (see "Accuracy").
2. **The base is applied at full resolution.** The fast guided filter (He & Sun 2015):
   - The proxy keeps only the coefficients (a, b).
   - Each output pixel uses base = a·I + b, where I is its own full-resolution luminance and (a, b) is sampled bilinearly from the proxy.
   - This is why the base keeps the edges of the full image, not of the proxy.
3. **`develop()` is one pointwise function, shared by the view and the export:**
   - white balance;
   - base compression toward mid-grey;
   - clarity (detail = I − base, scaled);
   - contrast around the log2(0.18) pivot;
   - exposure;
   - saturation.
4. **The view renders display pixels only.**
   - **Fit view:** a trilinear sample of a 2×2 box mip chain.
   - **100% view:** `textureLoad` at level 0.
   - **Export:** 2048² compute tiles over the whole frame.
5. **What reruns when.**
   - A white-balance change recomputes the moments. They are reduced in two stages: full resolution → 4×4 blocks at level 2 → the proxy. That is many short GPU threads instead of a few long ones.
   - A radius or eps change reruns only the four box filters and the coefficients.
   - Every other slider reruns only the view pass.
   - Each box filter loads its 256 + 2r inputs into workgroup memory once.

## Results (M2 Max, macOS 27.2, built-in display at 120 Hz, 2800×1736 px Rgba16Float surface)

### Quality

From `quality-final.txt`; the PNGs are in `build/spike-results/edit/quality-final/`.

| Check | Result |
|---|---|
| Halo at the window edge, clarity +1, guided base | +0.026 stops bright side, −0.009 dark side |
| Same, plain blur base of the same radius | **+2.43 / −2.26 stops**: the halo a guided base exists to prevent |
| Identity: neutral settings rendered twice | max difference 0 |
| Proxy base vs a base computed at level 2 | p99 0.003, max 0.23 stops; none over 0.25 |
| Proxy base vs a base computed at level 1 (5824×4368) | mean 0.0006, p99 0.003, p99.9 0.04, max 0.27 stops; 0.002% over 0.25 |

What the images show:
- **Guided base:** the halos of the blur base are gone:
  - the glow around the window;
  - the light rims at the panel borders;
  - the wedge and ramps bending.
- **eps 0.05:** this setting treats mid-contrast texture as edges, so clarity barely lifts the texture panel. eps needs tuning on real photographs; the debug target cannot settle it.
- **Fit view:** the zone plate shows secondary rings, because the 2×2 box mips alias. A better downsampling filter for the display pyramid is open work.

### Accuracy of the moments

Error is against a base computed at level 1 (5824×4368), in stops.

| Proxy moments taken from | p99 | max | > 0.25 stop | Cost of a white-balance rebuild |
|---|---|---|---|---|
| A mip at the proxy level (first attempt) | 0.59 | 8.19 | zone plate 33% | — |
| Full resolution (default) | 0.003 | 0.27 | 0.002% | 5.9 ms |
| Mip level 1 | 0.083 | 0.33 | 0.002% (the error is in the zone plate and noise; every other panel stays ≤0.008 at p99) | 2.1 ms |
| Mip level 2 | 0.39 | 1.06 | 2.1% (zone plate 25%) | 1.6 ms |

The first row used a level-3 proxy; the others use level 4.

### Drag (`bench-final.txt`, 240 frames a phase, budget 8.33 ms)

"Late" counts frame intervals over 12.5 ms. Latency runs from the new slider value until the GPU finishes the frame, minus the wait for a drawable.

| Phase | Interval p99 | Late | Latency p95 | Latency max |
|---|---|---|---|---|
| Fit, clarity drag | 8.92 ms | 0 | 2.20 ms | 3.81 ms |
| Fit, radius drag (base every frame) | 9.62 ms | 0 | 4.95 ms | 6.21 ms |
| Fit, every slider incl. white balance, every frame | 10.92 ms | 2 | 8.26 ms | 17.7 ms |
| 100%, clarity drag | 9.96 ms | 0 | 2.31 ms | 7.49 ms |
| 100%, pan + every slider every frame | 9.32 ms | 1 | 7.99 ms | 17.3 ms |

Moments from mip level 1, both every-slider phases (`bench-final-moments-l1.txt`): latency p95 6.85 ms, max 9.5 ms, 1 late frame.

### GPU cost

Throughput figures: n passes in one command buffer, wall time ÷ n, at full clocks.

| Work | Cost |
|---|---|
| View pass, fit (2800×1736) | 0.39 ms |
| View pass, 100% | 0.18 ms |
| Base rebuild: radius or eps | 0.72 ms |
| Base rebuild: white balance (moments from full resolution) | 5.9 ms |
| Full 101.8 MP apply, 30 tiles | 4.1 ms GPU, 11.3 ms wall |

**Memory:**
- 1.45 GB after the interactive phases (the source with mips is 1,035 MB).
- 2.04 GB after the export and the throughput loops ran.
- The pass bar is 3 GB; Swift needs 5.3–6.2 GB.

### The way there

Each row is the base GPU time during a radius drag. Numbers are medians inside the interactive run, where the GPU runs at lower clocks than the throughput figures above.

| Step | Base on a radius drag | Late frames, radius drag |
|---|---|---|
| Moments from full res every rebuild, naive O(r) box, level-3 proxy | 10.3 ms | 35 |
| Moments cached by white balance, box in workgroup memory | 4.9 ms | 2 |
| Level-4 proxy | 2.2–2.6 ms | 0 |

## Findings

1. **A guided base on a proxy is accurate enough.**
   - **Accuracy:** with moments from full resolution, the level-4 proxy is within 0.003 stops of a base 64× its size at p99.
   - **Halos:** a plain blur of the same radius halos by 2.4 stops; the guided base by 0.03.
   - **Moments:** taking them from a mip is the trap. Fine texture loses its variance, and the zone plate went 8 stops wrong.
2. **Clarity, compression, exposure and the other pointwise sliders cost only the view pass.**
   - The view pass takes 0.2–0.4 ms GPU.
   - These sliders drag at 120 Hz with no late frames and 2–3 ms latency, at fit and at 100%.
3. **A radius or eps change costs 0.7 ms GPU and holds 120 Hz.**
4. **White balance is the only expensive slider.** It changes luminance per hue, so it needs new moments, and that means reading all 100 MP (about 5 ms, near the floor: the whole export takes 4.1 ms). It holds a 60 Hz budget (p95 8.3 ms) but drops 1–2 frames in 240 at 120 Hz. Proposal:
   - **During a white-balance drag:** take the moments from mip level 1, which costs 2.1 ms and stays within 0.33 stops max.
   - **On release:** refine once from full resolution.
5. **A 100 MP export apply is about 4 ms of GPU.**
   - The wall time is 11 ms, because the 30 tiles wait for each other.
   - Export speed will be decided by encoding, not by the edit.

## Not covered

- **Local Laplacian**, the other half of spike 2. It is the better clarity/structure operator; the guided filter here is its cheaper fallback.
- **The view-pass timestamps.** On this Mac a render pass's end-of-pass timestamp resolves to the previous frame's value. That holds even from a separate, later submission, while compute-pass timestamps are fine. The per-phase "view GPU" column of the bench therefore reads 0 and should be ignored; the view cost above comes from throughput loops.
- **Pipeline compile stutter** (spike 4) and **CPU/GPU parity** (spike 5).
- **Real photographs.** eps and radius defaults need them. Every image here is synthetic.
- **Windows and Linux.**
