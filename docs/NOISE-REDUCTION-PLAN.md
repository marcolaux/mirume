# Noise reduction upgrade — findings & implementation plan (2026-12-19)

> **Status:** `B1–B4` + parent-band chroma edge guard are **implemented and passing all workspace tests & clippy in the uncommitted working tree** (backed up at [`build/dfine-study/b1-b4-working-tree.patch`](../build/dfine-study/b1-b4-working-tree.patch)). **`B5–B7` + `tools/quality` regression run + preview build** are planned below for **2026-12-20**. Phase 2 (opt-in local `"AI Denoise"`) is documented in §6 and deferred until `ort` lands in `crates/ml`.
>
> **Owners:** `crates/develop` (`spatial.rs`, `shaders/spatial.wgsl`, `params.rs`, `cpu.rs`, `gpu.rs`, `tests/stage123_parity.rs`). Optional Easy Mode slider (`B7`) touches `crates/ui` (`inspector_tabs.rs`, `locales/{en,de}.ftl`) — check with `mirume-48` / the user if another session is active in `crates/ui`.

---

## 1. Goal

Deliver a **zero-touch, 120 Hz-friendly, cross-platform noise reduction engine** in `crates/develop` that:

1. **Beats Nik Collection 9 — Nik 9 Dfine (`v9.2.0.5`) across the board** — low ISO, mid ISO, extreme ISO (`12,800–51,200`), Color RAWs, Monochrome-sensor RAWs, JPEGs/TIFFs, and scanned film — without Dfine's silent failure modes, waxy midtone smoothing, or film-grain smearing.
2. **Works out of the box with zero slider micromanagement** at the untouched Color RAW default (`Luminance = 30, Color = 50, Detail = 50`), adapting automatically to each image's measured physical noise level from ISO 100 to ISO 51,200.
3. **Keeps `Luminance NR`, `Color NR`, and `NR Detail` (`0..100`) 100% live and predictable** for photographers who want finer control, with strict CPU/GPU parity (`≤ 1/255`) on macOS, Windows, and Linux.

---

## 2. Summary of the 2026-12-19 Study (`build/dfine-study/`)

We benchmarked **Nik 9 Dfine (`v9.2.0.5`)**, **Mirume `v0.2.1` (`854b4d5`)**, **Mirume `B1–B4` (working tree)**, and three **Universal ML denoisers (`DRUNet`, `SCUNet-PSNR`, `NAFNet-SIDD-width32`)** across **18 cases** spanning ISO 200 to ISO 51,200:

- **6 ground-truth 16-bit synthetic sensor-noise charts** (`chart_color_iso{01600,06400,25600}`, `chart_bw_iso{01600,06400,25600}`): flat tonal steps (`0.06..0.90`), ColorChecker patches, strong & weak sine sweeps (`128 px → 2.5 px`), slanted edges, isoluminant color edges, and micro-texture patches.
- **5 Color RAWs** (`raw.pixls.us`, CC0): Sony A7 III (`ISO 400`), Canon EOS 550D/T2i (`ISO 1600`), Sony RX1R (`ISO 6400`), Nikon D7000 night skyline (`ISO 12,800`), Canon EOS R50 (`ISO 32,000`).
- **2 True Monochrome-sensor RAWs** (`raw.pixls.us`, CC0): Pentax K-3 III Monochrome (`ISO 200`), Leica M Monochrom Typ 246 (`ISO 1600`).
- **5 Web JPEGs** (Wikimedia Commons): Panasonic GH5S (`ISO 51,200` color), Ilford HP5+ 400 35mm film scan, Leica M246 (`ISO 1250`), Leica M Monochrom (`ISO 2500`), Sony A7C B&W (`ISO 25,600`).

### 2.1 What Nik 9 Dfine (`v9.2.0.5`) actually does

Reverse-engineered via static binary inspection (`01-nik9-dfine-internals.md`) and live Accessibility + IFD 1 TIFF tag `65006` (`DxONonDestructiveData`) runs (`04-dfine-run-notes.md`):

- **No machine learning in Dfine's denoiser.** The only neural models inside `Nik 9 Dfine.app` are SAM and DepthAnything for local masking. The denoiser (`DxOCorrectionEngine`) converts RGB to float32 YCbCr, runs a classical 2D wavelet forward transform (`nwave_*`), thresholds wavelet bands per scale × channel × color range (`Selective Adjustments` seeds Red, Orange, and Blue ranges at `100% / 100%`) using a 25,928-byte auto-measured flat-patch profile (`DfineProfileBinaryData`), and runs the inverse transform.
- **TIFF & JPEG only.** Rejects RAW, DNG, and PNG; operates strictly post-tone in display space.
- **Silent failure mode on dark / high-contrast photos.** When its automatic patch picker fails to find qualifying unclipped flat rectangles, Dfine writes `DfineActive: true` into tag `65006` while saving **bit-identical noisy input pixels** (`Nikon D7000 ISO 12,800` across all 5 variants and even a manual sky rectangle; `Leica M Monochrom ISO 2500` JPEG left `95%` of noise untouched).
- **Inert switches.** `Kantenerhaltung` (*Edge Preservation* at `50%` and `100%`) changes chart PSNR by `≤ 0.007 dB` and detail metrics by `≤ 0.004`.
- **Texture & film penalties.** Over-smooths midtone micro-texture at ISO ≤ 6400 (`Canon T2i ISO 1600`, `Sony RX1R ISO 6400` stone, `Leica M246` water ripples) and smears `Ilford HP5+` film grain into blotchy plastic (`41%` grain kept).

### 2.2 Five-way headline scorecard (`09-mirume-v2-vs-dfine-vs-ml.md`)

*(Mirume columns below are measured at `L55 / C65 / D25`; §4 `B5` makes the untouched RAW default automatically hit this curve at high ISO while staying gentle at base ISO.)*

| Metric | Nik 9 Dfine Auto | Mirume `v0.2.1` | **Mirume `B1–B4` (now)** | ML `DRUNet` | ML `SCUNet-PSNR` |
|---|---|---|---|---|---|
| `chart_color_iso01600` PSNR (noisy `34.0 dB`) | 40.5 dB | 41.2 dB | **41.7 dB** *(42.2 peak)* | 37.2 dB | 41.4 dB |
| `chart_color_iso06400` PSNR (noisy `26.7 dB`) | 34.3 dB | 34.4 dB | **36.3 dB** *(36.7 peak)* | 30.0 dB | 39.3 dB |
| `chart_color_iso25600` PSNR (noisy `19.5 dB`) | 27.8 dB | 26.5 dB | **29.8 dB** *(29.9 peak)* | 23.6 dB | 34.4 dB |
| `chart_bw_iso01600` PSNR (noisy `38.1 dB`) | 44.2 dB | 42.9 dB | **45.2 dB** *(46.2 peak)* | 53.2 dB | 42.5 dB |
| `chart_bw_iso06400` PSNR (noisy `30.5 dB`) | 36.9 dB | 34.8 dB | **39.0 dB** *(39.8 peak)* | 46.2 dB | 41.9 dB |
| `chart_bw_iso25600` PSNR (noisy `22.5 dB`) | 29.4 dB | 26.0 dB | **31.6 dB** *(32.5 peak)* | 37.2 dB | 36.7 dB |
| **Mean 6-chart PSNR** | 35.50 dB | 34.30 dB | **37.28 dB** | 37.90 dB | 39.37 dB |
| **Coarse `4–12 px` shadow mottle left** (5 high-ISO cases) | 41% | 87% | **18%** | 33% | 40% |
| **Shadow color cast** (OKLab chroma; noisy `0.009`) | 0.010 | 0.030 *(violet)* | **0.006** *(neutral)* | 0.009 | 0.015 |
| **Ilford HP5+ film grain kept** | 41% *(smeared)* | 78% | **83%** *(natural)* | 8% *(erased)* | 9% *(erased)* |
| **Silent failure rate** (18 cases) | 2 / 18 (11%) | 0 / 18 | **0 / 18** | 0 / 18 | 0 / 18 |
| **24 MP runtime** (Apple M2 Max GPU) | ~4 s *(+ launch)* | ~1.0 s | **~1.4 s** | 25 s *(14.5 s ORT)* | 75 s MPS / 13.5m CoreML |
| **Commercial license clean to ship** | Proprietary | **Yes (ours)** | **Yes (ours)** | **No** (DIV2K/BSD) | **No** (DIV2K/BSD) |

*(Note: `NAFNet-SIDD-width32` is MIT-clean on weights, but overfit to 5 smartphone sensors: it scored only `33.6 dB` on `chart_color_iso01600` — worse than the noisy input's `34.0 dB` — collapsed 3–4 px weak sines to `MTF 0.02`, and hallucinated `11×` colored blotches onto pure B&W images.)*

### 2.3 Study artifacts & reports on disk (`build/dfine-study/`, git-ignored)

- `01-nik9-dfine-internals.md` — static + binary + schema analysis of Nik 9 Dfine; compiled helpers `bin/ax` and `bin/hid`.
- `02-mirume-nr-architecture.md` — mathematical audit of `v0.2.1` NR; wrappers `mirume-render/render_tiff.py` and `measure_tiff.py`.
- `03-web-dataset.md` & `samples/manifest.json` — 22 verified public RAW + JPEG test images; `chart/` holds the 6 synthetic 16-bit ground-truth pairs.
- `04-dfine-run-notes.md` & `results/metrics_dfine.json` — automated Nik 9 Dfine run (`harness/run_dfine.py`).
- `05-mirume-run-notes.md` & `results/metrics_mirume.json` — 118 `v0.2.1` GPU renders (`harness/run_mirume.py`).
- `06-head-to-head-verdict.md`, `results/comparison_summary.json`, `results/montages/*.png`, `results/dashboard.html` — visual + quantitative diagnosis of defects `R1–R4` and design of `B1–B5`.
- `07-universal-ml-denoising-research.md` — primary-source code/dataset/weights license audit + ONNX Runtime 1.32 CoreML EP benchmarks on M2 Max.
- `08-ml-experiment-notes.md` & `results/metrics_ml.json` — PyTorch MPS benchmark of `DRUNet`, `SCUNet-PSNR`, and `NAFNet-SIDD-width32`.
- `09-mirume-v2-vs-dfine-vs-ml.md`, `results/metrics_mirume_v2.json`, `results/montages_v2/*.png`, `results/dashboard_v2.html` — 4-way re-benchmark of `B1–B4` (`harness/run_mirume_v2.py`, `harness/build_visuals_v2.py`).
- `b1-b4-working-tree.patch` — full `git diff` backup (`88 KB`) of the uncommitted `B1–B4` working-tree changes.

*(Temporary weights and scratch buffers are registered in `SAFE-TO-DELETE.txt` via `scripts/leftovers.py`.)*

---

## 3. Already Implemented in Working Tree (`B1–B4`)

Four files are currently modified and uncommitted on `main` (`854b4d5`), passing `cargo clippy` (workspace + `turbojpeg,libraw`), `cargo test -p mirume-develop --locked` (98 tests incl. ≤1 LSB GPU/CPU parity), and `cargo test --workspace --locked --no-fail-fast`:

1. [`crates/develop/src/spatial.rs`](../crates/develop/src/spatial.rs)
2. [`crates/develop/src/shaders/spatial.wgsl`](../crates/develop/src/shaders/spatial.wgsl)
3. [`crates/develop/tests/stage123_parity.rs`](../crates/develop/tests/stage123_parity.rs)
4. [`docs/RUST-ARCHITECTURE.md`](../docs/RUST-ARCHITECTURE.md)

*(If the shared worktree is ever reset before tomorrow's commit, restore with `git apply build/dfine-study/b1-b4-working-tree.patch`.)*

### Exact `B1–B4` changes in place

- **`B1` — Black-pixel lifting, neutral-additive shadow blend, `nr_nonneg`, and sub-1σ chroma fade** (fixes `R1` frozen black pepper & shadow darkening, and `R2` violet/magenta shadow cast):
  - Removed the `if y0 < 1e-6 { continue; }` skip and `clamp(y_out / y0, 0, 4)` ceiling.
  - `nr_luma_reconstruct_px` (`spatial.rs:1158–1168`) and `nr_luma_reconstruct` (`spatial.wgsl:686–705`) give every pixel — including `y0 == 0` — exact denoised luminance `y_out`:
    - `sig = nr_luma_sigma(bands, y_loc)` (scene-linear pixel σ summed across all 5 bands at coarse local luminance `y_loc`).
    - `w = smoothstep(3.0 * sig, 12.0 * sig, y_out)` (weighted on denoised `y_out` so per-pixel noise cannot correlate weight with chroma sign).
    - `t = 1.0 + w * (min(y_out / max(y0, sig), 4.0) - 1.0)`, `add = y_out - t * y0`, `rgb = px * t + add`.
    - Well above noise (`w = 1`), pixel chromaticity is scaled multiplicatively; near black (`w → 0`), `ΔY` is added neutrally to R, G, and B alike so green-poor noisy pixels are no longer multiplied up into magenta.
  - No per-channel clamp runs between the luma and chroma passes (`colour_follows = col_amt > 0.0`), preserving exact linear `R − G` and `B − G` statistics below zero.
  - `nr_nonneg(rgb, y)` (`spatial.rs:1174–1181`, `spatial.wgsl:676–681`) desaturates any negative channel back to zero **at constant luminance `y`** (`k = y / (y - min_rgb)`), preventing per-channel black clipping from lifting the noisier R and B means into a violet bias.
  - `cnr_reconstruct` (`spatial.rs:1441–1451`, `spatial.wgsl:795–812`) fades smoothed opponent chroma to neutral grey where smoothed luminance `yd` lies below 1σ of total pixel color noise (`q = smoothstep(0.25, 1.0, yd / sqrt(na * yd + nb))`), eliminating input black-clipping cast in deep neutral shadows while leaving dim colored surfaces (`SNR ≥ 1.5`) untouched.
- **`B2` — 5-band luminance pyramid (`1, 2, 4, 8, 16 px`)** (fixes `R3` coarse `4–12 px` shadow mottle):
  - `NR_LEVELS` raised from `3` to `5` (`spatial.rs:849`), matching `CNR_LEVELS = 5`.
  - Coarse `32 px` cells are pooled `NOISE_POOL = [1, 1, 1, 2, 4]` (`spatial.rs:1032`) with median bias factors `NOISE_QUIET_BIAS = [0.95, 0.90, 0.80, 0.80, 0.80]` and unmeasured-band falloff `0.25`.
  - Coarse luminance bands use gentler threshold weights `NR_BAND_WEIGHT = [1.0, 1.0, 0.9, 0.75, 0.6]` (`spatial.rs:857`) so gradual tonal shading is never flattened.
  - GPU `encode_noise_reduction` (`spatial.rs:2519–2595`) streams 3 pyramid levels alive at a time (`fine`, `next`, `next2`), matching the chroma pass's low VRAM footprint.
- **`B3` — 3×3 neighborhood + parent-band bivariate Wiener shrinkage** (fixes `R4b` soft-threshold edge contrast loss & `R4c` isolated spikes):
  - `nr_band_gain_cpu` (`spatial.rs:1114–1148`) and `nr_band_shrink` (`spatial.wgsl:620–661`) compute noise-normalized 3×3 energy at step `2^k` plus `0.5×` parent band `k + 1` energy (`NR_PARENT_WEIGHT = 0.5`), applying non-negative garrote shrinkage `g = max(0, 1 - k² / e)`. Strong edges approach `g → 1.0` with zero soft-threshold contrast bias.
- **`B4` — Structure-coherent `NR Detail` gating** (fixes `R4a` unconditional `32.5%` raw-noise floor):
  - `coh = clamp((e - 1.6) / (e + 1.6), 0, 1)` (`NR_COHERENT_ENERGY = 1.6`), `k = k_band * (1.0 - 0.65 * detail_keep * coh)`.
  - Pure flat noise (`e ≈ 1.0 ⇒ coh = 0`) is cleaned fully regardless of `NR Detail`, while coherent weak texture (`e > 1.6 ⇒ coh > 0`) lowers the threshold proportionally to `NR Detail`.
- **Chroma edge-bleed fix:**
  - `cnr_band_gain_cpu` (`spatial.rs:1357–1383`) and `cnr_shrink` (`spatial.wgsl:749–788`) weigh in parent band `k + 1` energy at `CNR_PARENT_WEIGHT = 1.0`, preserving the fine opponent bands that cancel 8–16 px coarse spread next to saturated color edges (cutting red-to-dark bleed by >2×).

---

## 4. Tomorrow's Build Plan (`B5–B7`)

 inspection of the 4-way `montages_v2` (`09-mirume-v2-vs-dfine-vs-ml.md`) surfaced **two remaining engine gaps** between "great when manually set to `L55`" and **"beats Dfine out of the box with zero slider micromanagement"**, plus **one optional Easy Mode UX enhancement**:

1. **`B5` — Noise-severity auto-scaling (`σ_mid`-adaptive Smart Auto curve) + slider travel calibration.**
2. **`B6` — Eliminating high-ISO shadow pinpricks (`Canon R50 ISO 32,000`): 1-tap impulse trimming in `nr_band_gain` + noise-aware `RAW_CAPTURE_SHARPENING` threshold.**
3. **`B7` *(Optional UX decision)* — Single-knob `"Noise Reduction"` slider in 6-Section Easy Mode (`Effects`).**

---

### Step `B5`: Zero-Touch `σ_mid`-Adaptive Smart Auto Curve & Slider Travel

#### Why this is needed
Currently, `apply_noise_reduction_cpu` (`spatial.rs:1515`) and `encode_noise_reduction` (`spatial.rs:2552`) map the slider linearly:
```rust
let sig = (lum_amt / 100.0) * NR_SIGMAS_AT_100; // NR_SIGMAS_AT_100 = 2.5
```
At the untouched Color RAW default (`RAW_DEFAULT_LUMA_NR = 30.0`, `RAW_DEFAULT_COLOR_NR = 50.0`, `detail = 50.0` in `params.rs:166–182`):
- `L = 30` always yields `sig = 0.75` (`k² = 0.5625`). On pure flat noise (`e ≈ 1.0`), `g = 1 - 0.5625 / 1.0 = 0.44` — leaving **~55% of noise behind regardless of ISO**.
  - At **ISO 100–800**, `0.60–0.75σ` is ideal (removes subtle shadow grain while preserving 100% of pore/foliage crispness).
  - At **ISO 6,400–32,000**, leaving 55% of huge sensor noise looks gritty out of the box; the user currently has to open `Advanced ▸ Detail` and drag `Luminance NR` to `~55` (`sig = 1.375`, `k² = 1.89`) and `Color NR` to `~65` (`sig = 1.625`) to get the Dfine-beating render shown in `montages_v2`.
- Meanwhile, because `L = 55` already removes `~85–90%` of flat noise, the upper half of the slider (`55..100`, `k² = 1.89..6.25`) compresses all remaining usable travel into `30..60` and makes `75..100` overly aggressive.

#### Key architectural advantage: zero extra GPU passes, automatic CPU/GPU parity
On **both** CPU (`spatial.rs:1475`, `1345`) and GPU (`spatial.rs:2540`, `2638`), `fit_noise_model` and `fit_chroma_noise_model` **already run on the CPU host** (after reading back the tiny `cw × ch` `32 px`-cell stats textures) *before* `sig` is placed into `SpatialUniforms.p0[2]` for `nr_band_shrink` and `cnr_shrink`!

Therefore:
- Both CPU and GPU call the **exact same pure-Rust functions** `effective_luma_sigmas(lum_amt, &model)` and `effective_chroma_sigmas(col_amt, &chroma_model)`.
- **No new WGSL uniforms or passes are needed**, and CPU/GPU parity is automatic.

#### Mathematical specification

1. **First 10-minute calibration script tomorrow morning:**
   Log `model.luma_sigma(0.18)` and `chroma_sigma_mid = (ab[0] * 0.18 + ab[1]).max(0.0).sqrt()` (at scene-linear mid-grey `y = 0.18`, before Stage 3 base curve on RAWs and in linearized sRGB on stills) across all 18 study cases + the 8 `examples/` RAWs (`tools/quality`) to pin the exact two knees `(NR_AUTO_SIGMA_LOW, NR_AUTO_SIGMA_HIGH)`.
   - Expected scene-linear `model.luma_sigma(0.18)` magnitudes:
     - Base ISO 100–400 RAWs (`Sony A7 III ISO 400`): `~0.003–0.006`
     - Mid ISO 1600–3200 RAWs (`Canon T2i ISO 1600`, `Sigma fp ISO 3200`): `~0.010–0.016`
     - High ISO 6400–32,000 RAWs (`Sony RX1R ISO 6400`, `Nikon D7000 ISO 12800`, `Canon R50 ISO 32000`): `~0.022–0.055`

2. **Piecewise-smooth Luminance curve (`effective_luma_sigmas` in `crates/develop/src/spatial.rs`):**
   Keep `RAW_DEFAULT_LUMA_NR = 30.0` unchanged in `params.rs` (100% wire-compatible with saved recipes). Anchor `L = 30.0` to `k_auto(σ_mid)`:

   ```rust
   /// Clean base-ISO midtone noise knee (`y = 0.18`, scene-linear) where `L = 30` stays gentle.
   const NR_AUTO_SIGMA_LOW: f32 = 0.005; // refine from 18-case table tomorrow morning
   /// High-ISO midtone noise knee (`y = 0.18`, scene-linear) where `L = 30` reaches full auto cleanup.
   const NR_AUTO_SIGMA_HIGH: f32 = 0.032; // refine from 18-case table tomorrow morning
   /// Threshold multiple `k` at `L = 30` on clean base-ISO images (gentle, zero micro-detail loss).
   const NR_K_AUTO_CLEAN: f32 = 0.60;
   /// Threshold multiple `k` at `L = 30` on noisy high-ISO images (matches today's L55 = 1.375 sweet spot).
   const NR_K_AUTO_HIGH: f32 = 1.38;
   /// Ceiling multiple `k` at `L = 100` (extra-smooth look without plasticizing midtones).
   pub const NR_SIGMAS_AT_100: f32 = 2.35;

   #[inline]
   pub fn effective_luma_sigmas(lum_amt: f32, model: &NoiseModel) -> f32 {
       let l = lum_amt.clamp(0.0, 100.0);
       if l <= 0.0 {
           return 0.0;
       }
       let sigma_mid = model.luma_sigma(0.18);
       let t_iso = sstep(NR_AUTO_SIGMA_LOW, NR_AUTO_SIGMA_HIGH, sigma_mid);
       let k_auto = NR_K_AUTO_CLEAN + (NR_K_AUTO_HIGH - NR_K_AUTO_CLEAN) * t_iso;
       if l <= 30.0 {
           (l / 30.0) * k_auto
       } else {
           let u = (l - 30.0) / 70.0;
           k_auto + u * (NR_SIGMAS_AT_100 - k_auto)
       }
   }
   ```

3. **Matching Chroma curve (`effective_chroma_sigmas` in `crates/develop/src/spatial.rs`):**
   Keep `RAW_DEFAULT_COLOR_NR = 50.0` unchanged in `params.rs`. Anchor `C = 50.0` to `kc_auto(σ_c_mid)`:

   ```rust
   const CNR_AUTO_SIGMA_LOW: f32 = 0.004;
   const CNR_AUTO_SIGMA_HIGH: f32 = 0.025;
   const CNR_K_AUTO_CLEAN: f32 = 1.25; // today's C = 50 (0.50 * 2.5)
   const CNR_K_AUTO_HIGH: f32 = 1.65;  // today's C = 66 (0.66 * 2.5)

   #[inline]
   pub fn effective_chroma_sigmas(col_amt: f32, model: &ChromaNoiseModel) -> f32 {
       let c = col_amt.clamp(0.0, 100.0);
       if c <= 0.0 {
           return 0.0;
       }
       let [a, b] = model.pixel_noise_line();
       let sigma_c_mid = (a * 0.18 + b).max(0.0).sqrt();
       let t_iso = sstep(CNR_AUTO_SIGMA_LOW, CNR_AUTO_SIGMA_HIGH, sigma_c_mid);
       let kc_auto = CNR_K_AUTO_CLEAN + (CNR_K_AUTO_HIGH - CNR_K_AUTO_CLEAN) * t_iso;
       if c <= 50.0 {
           (c / 50.0) * kc_auto
       } else {
           let u = (c - 50.0) / 50.0;
           kc_auto + u * (CNR_SIGMAS_AT_100 - kc_auto)
       }
   }
   ```

4. **Behavior across all user scenarios:**
   - **Color RAW at default `{}` (`30 / 50 / 50`):**
     - ISO 100–400 → `k ≈ 0.60, kc ≈ 1.25` (lighter than `v0.2.1` on luma, 100% edge acutance).
     - ISO 1600–3200 → `k ≈ 1.00, kc ≈ 1.45` (clean shadows, crisp grain-free midtones, zero waxiness).
     - ISO 6400–32,000 → `k ≈ 1.38, kc ≈ 1.65` (automatically hits the Dfine-beating `L55/C65` sweet spot!).
   - **Manual slider adjustments (`0..100`):**
     - `L = 0` / `C = 0` → exact off (`0.0`).
     - `0..30` → smooth proportional dial-back toward original grain.
     - `30..100` → smooth, well-spaced extra smoothing all the way to `100` (`k = 2.35`), with no cliff at `55`.
     - **`NR Detail` (`0..100`, default `50`)** → completely independent; `reach = NR_DETAIL_REACH * (D / 100.0)` continues to raise micro-texture protection (`50 → 100`) or smooth noisy edges/textures (`50 → 0`).
   - **Monochrome-sensor RAWs (`CfaPattern::Monochrome`):** stay `NR = off` by default (`params.rs:254`, commit `66715e0`); when the user raises `Luminance NR` manually, `effective_luma_sigmas` gives the same well-behaved travel.

#### Exact code sites to update for `B5`
- `crates/develop/src/spatial.rs`:
  - Add `effective_luma_sigmas` and `effective_chroma_sigmas`.
  - In `apply_luma_noise_reduction_cpu` (`:1456`): accept `lum_amt: f32` instead of pre-multiplied `sig: f32`, compute `let sig = effective_luma_sigmas(lum_amt, &model);` right after `fit_noise_model` (`:1475`).
  - In `apply_chroma_noise_reduction_cpu` (`:1389`): replace `let sig = (col_amt / 100.0) * CNR_SIGMAS_AT_100;` with `let sig = effective_chroma_sigmas(col_amt, &model);` right after `fit_chroma_noise_model` (`:1402`).
  - In `encode_noise_reduction` (`:2552` and `:2643`): call `effective_luma_sigmas(lum_amt, &model)` and `effective_chroma_sigmas(col_amt, &model)`.
  - Update doc comments in `params.rs:166–173` and `docs/RUST-ARCHITECTURE.md`.

---

### Step `B6`: Eliminate High-ISO Shadow Pinpricks (`Canon R50 ISO 32,000`)

#### Root cause diagnosis (from `09-mirume-v2-vs-dfine-vs-ml.md` & `montage_color_iso32000_canonr50.png`)
In the 4-way v2 Canon R50 ISO 32,000 montage, the magenta/violet cast is completely gone (`0.044 → 0.006`), and `99%` of mottle is gone, **but scattered tiny 1-pixel dark pinpricks ("pepper") remain visible on dark green foliage** at both `Default` and `L55`.

Code inspection shows **two coupled causes**:

1. **Cause `B6a` — Lone 1-pixel outlier contaminating the 3×3 neighborhood energy in `nr_band_gain_cpu` / `nr_band_shrink`:**
   - In `nr_band_gain_cpu` (`spatial.rs:1129–1147`) and `nr_band_shrink` (`spatial.wgsl:629–653`), `e` is the unweighted mean of `(f - c)² / var` across all 9 taps of the 3×3 neighborhood (plus `0.5×` parent).
   - At ISO 12,800–32,000, sensor read-noise tails and demosaiced cold/hot pixels produce occasional single-pixel spikes or deep black pits where one tap has `d² / var ≈ 18–28` while its 8 neighbors are pure noise (`≈ 1.0` each).
   - That single tap pulls the 9-tap mean `e = (22 + 8) / 9 = 3.33` well above `k² = 1.89` (`L55`), AND triggers `coh = (3.33 - 1.6)/(3.33 + 1.6) = 0.35` (lowering `k` via `NR Detail`!), so `g = 1 - k²/e` keeps **40–60% of the isolated spike/pit**!

2. **Cause `B6b` — Stage 5 `RAW_CAPTURE_SHARPENING` (`amount = 150, radius = 0.8, threshold = 0.5`) re-amplifying residual shadow noise at `12.92×` sRGB-toe slope:**
   - `RAW_CAPTURE_SHARPENING` (`params.rs:180`) runs in **Stage 5** (`cpu.rs:1038`, `gpu.rs:3392`), *after* the RAW base curve + tone (`Stage 3`).
   - Inside `apply_sharpening_cpu` (`spatial.rs:1553–1591`) and `sharpen_apply` (`spatial.wgsl:852–895`), `y = encode_display_scalar(l)` uses the sRGB transfer function whose dark-shadow slope (`l ≤ 0.00313`) is **`12.92×`**, with `threshold = 0.5 / 255.0 = 0.00196` and `gain = 0.9` (`amount = 150`).
   - Any tiny surviving linear shadow dip of `Δl = -0.0015` becomes `Δy = -0.0194` (`5 / 255`, **10× above** the `0.5 / 255` gate!) and gets amplified by `1.9×` (`y + 0.9 * d`), punching surviving noise troughs straight down into dark 1-pixel pinpricks!

#### Fix `B6a`: 1-Tap Impulse Trimming in `nr_band_gain_cpu` & `nr_band_shrink` (CPU + WGSL)

Track the maximum single-tap energy `emax` inside the existing 3×3 loop (zero extra texture fetches, 5 lines of scalar ALU, identical in Rust and WGSL):

- A **real edge, thin twig, hair, ripple, or fine sine wave** spans at least 2–3 taps of a 3×3 window, so the mean of the *other 8 taps* `e_rest = (e_sum - emax) / 8.0` is **also elevated** (`> NR_COHERENT_ENERGY`).
- An **isolated 1-pixel impulse (salt or black pepper pit)** has `emax ≫ 1` while its other 8 taps are ordinary background noise (`e_rest ≈ 1.0`).
- Clamping the single loudest tap to `cap = max(3.0 * e_rest, NR_COHERENT_ENERGY)` before normalizing `e`:
  ```rust
  // Inside the 3x3 loop of nr_band_gain_cpu (and identically in WGSL nr_band_shrink):
  let tap = (f - c) * (f - c) / var([a, b], c);
  e += tap;
  emax = emax.max(tap);
  // After the 3x3 loop:
  let e_rest = (e - emax) * (1.0 / 8.0);
  let tap_cap = (3.0 * e_rest).max(NR_COHERENT_ENERGY);
  let e_trimmed = e - (emax - tap_cap).max(0.0);
  let e = if parent.is_some() {
      (e_trimmed + NR_PARENT_WEIGHT * ep) * (1.0 / (9.0 * (1.0 + NR_PARENT_WEIGHT)))
  } else {
      e_trimmed * (1.0 / 9.0)
  };
  ```
- **Properties:**
  - Continuous and piecewise-differentiable (no branch jitter between CPU and GPU).
  - Isolated 1-px cold/hot spikes in quiet shadows (`e_rest ≈ 1.0`) have their single spike capped at `3.0`, dropping `e` from `~3.3` down to `~1.2` (`< k² = 1.90`) → **`g = 0` (100% eliminated)**!
  - Any 2+ pixel line, corner, twig, or sine wave has `e_rest > 1.5 → tap_cap > 4.5` (and for strong edges `3 * e_rest` is huge), so real edges and coherent textures keep **`g → 1.0` with zero loss**.

#### Fix `B6b`: Noise-Aware / Shadow-Protected Capture Sharpening (CPU + WGSL)

Prevent `RAW_CAPTURE_SHARPENING` from sharpening high-ISO residual noise in dark shadows while keeping base-ISO RAW sharpness **bit-for-bit identical**:

1. **Measure residual fine-band noise in Stage 2A and pass a threshold floor to Stage 5** (or return `(output, residual_fine_sigma)` from Stage 2A):
   - After Stage 2A NR runs with model `NoiseModel` and fine-band threshold `k0 = sig * NR_BAND_WEIGHT[0]`, the un-denoised / residual fine-band linear noise standard deviation at mid-shadow (`y = 0.04`) is approximately:
     - When NR is off (`sig == 0`, e.g. `L = 0` or monochrome RAW): `sigma_res = model_0` (`0` if NR didn't run).
     - When NR ran: even after `B5 + B6a`, residual fine-scale fluctuation is proportional to `sigma_fine_0 = 2.0 * (0.04 + NR_FLOOR).sqrt() * model.sigma(0, 0.04)` attenuated by `exp(-0.5 * k0 * k0)` (or simply proportional to `model.sigma(0, 0.04)` because sharpening sits downstream of the base curve's ~4–12× shadow slope!).
   - Specifically, when `RAW_CAPTURE_SHARPENING` is active on a RAW (and user `sharpening` has not explicitly overridden `threshold`), raise the effective display-space `threshold` in Stage 5 from `0.5 / 255.0` to:
     ```rust
     // Display-space fine noise floor from Stage 2A's measured band-0 sigma at y = 0.04:
     // At ISO 100–400, sigma_b0_disp ≈ 0.001 -> floor <= 0.5/255 (zero change to base-ISO sharpness!).
     // At ISO 6400–32000, sigma_b0_disp ≈ 0.008–0.022 -> raises threshold to ~2.0–5.5/255 so flat
     // foliage/shadow grain is below the gate while real twigs/edges (|d| >= 0.03) sharpen normally.
     let noise_thresh_255 = (K_SHARP_NOISE * sigma_b0_disp * 255.0).clamp(0.0, 8.0);
     let effective_thresh = sharp.threshold.max(f64::from(noise_thresh_255));
     ```
2. **Shadow dark-overshoot taper in `apply_sharpening_cpu` & `sharpen_apply` (`spatial.rs:1572–1586`, `spatial.wgsl:885–895`):**
   - Look at `apply_sharpening_cpu:1586`: sharpening already clamps bright overshoot at display white (`ceiling = (1.0 / peak).clamp(1.0, 8.0)`), **but has no floor against punching dark shadow dips toward black** (`nl / l` goes all the way to `0.0`, which turns a `-40%` shadow dip into a pure-black `0.0` pit!).
   - Adding a symmetric deep-shadow dark-undershoot cushion when `delta < 0.0` in dark shadows (`y < 0.12`):
     - Limit negative sharpening excursions in deep shadows (`y < 0.12`) or softly compress `delta < 0` relative to `y` (`nl >= 0.35 * l` when `y < 0.12`, or `tanh` floor proportional to `y`) so capture sharpening can **never** punch a non-black shadow pixel down to pure black (`0.0`)!
   - Check `tools/quality` sharpness scenarios on all 8 `examples/` RAWs afterwards to confirm 0 sharpness regression at base/mid ISO.

#### Exact code sites to update for `B6`
- `crates/develop/src/spatial.rs`:
  - `nr_band_gain_cpu` (`:1114–1148`): 1-tap impulse cap `B6a`.
  - `apply_noise_reduction_cpu` / `encode_noise_reduction`: return `(output, fine_noise_sigma_y04)` (or store `last_nr_fine_sigma: f32` alongside the `Stage2a` cache entry in `gpu.rs` and local variable in `cpu.rs:911`).
  - `apply_sharpening_cpu` (`:1553–1591`) & `encode_sharpening` (`:2750–2778`): accept `noise_threshold_floor_255: f32` (or fold into `Sharpening.threshold` when `is_raw` and user didn't set a lower custom threshold) + deep-shadow dark-undershoot guard.
- `crates/develop/src/shaders/spatial.wgsl`:
  - `nr_band_shrink` (`:620–661`): matching 5-line 1-tap impulse cap `B6a`.
  - `sharpen_apply` (`:885–895`): matching deep-shadow dark-undershoot guard (if used).
- `crates/develop/src/cpu.rs` (`:908–912`, `:1037–1039`) & `crates/develop/src/gpu.rs` (`StageCaches`, `hash_stage5` / `encode_sharpening` at `:2947–2960`, `:3387–3398`): wire `nr_fine_sigma` cleanly through the Stage 2A cache so Stage 5 cache invalidation stays exact whenever Stage 2A changes.

---

### Step `B7` *(Optional UX Polish — Confirm Before Editing `crates/ui`)*: Single-Knob `"Noise Reduction"` in Easy Mode

#### Context
- With `B5 + B6`, **Color RAWs need zero UI interaction in Easy Mode** — opening any ISO 100 to ISO 51,200 Color RAW automatically renders cleanly.
- However, **JPEGs / TIFFs** and **Monochrome-sensor RAWs** deliberately default to `NR = 0` (`off`). Today, `show_easy_mode_6` (`crates/ui/src/inspector_tabs.rs:5668–6065`) has **no Noise Reduction control**, forcing Easy Mode users into `Advanced ▸ Detail` whenever they open a noisy JPEG or high-ISO monochrome shot (or want a little more/less grain on a RAW).

#### Proposed minimal design
- **Placement:** `EasySection::Effects` (`crates/ui/src/inspector_tabs.rs:5938–5958`), right below `Grain` (keeps Easy Mode at 6 sections with zero extra chrome).
- **Localization (`crates/ui/locales/en.ftl` + `de.ftl`):**
  - EN: `Noise Reduction`
  - DE: `Rauschminderung`
- **Single-knob macro behavior (`0..=100`):**
  - Default value shown: `30` (`RAW_DEFAULT_LUMA_NR`) on Color RAWs, `0` on stills and Monochrome-sensor RAWs.
  - Moving the Easy slider to `v`:
    - Sets `nr.luminance = Some(f64::from(v))`.
    - On non-monochrome sources, couples `nr.color` along the natural anchor curve (`0..30 → 0..50`, `30..100 → 50..100`: `if v <= 30.0 { v * (50.0 / 30.0) } else { 50.0 + (v - 30.0) * (50.0 / 70.0) }`), *unless* `nr.color` was already independently customized away from the coupled curve in Advanced Mode.
    - Preserves `nr.detail` untouched (`None` → `50` structure-coherent default, or whatever custom `NR Detail` the user set in Advanced Mode).
  - Double-clicking the slider resets `recipe.noise_reduction = None` (restoring Smart Auto `30/50/50` on Color RAWs and `0` on stills/monochrome).
  - Update `easy_section_in_use(EasySection::Effects, ...)` (`:5606`), `EasySection::Effects` section Reset (`:6049`), `advanced_only_tools_in_use` (`:5656` — only flag `"Noise Reduction"` in the *"In Advanced"* banner when `detail` or decoupled `color` was customized in Advanced Mode), and `crates/ui/tests/wave3c_ui.rs:340`.

---

## 5. Verification Gates, Engine Versioning & Execution Checklist

### 5.1 Measurable acceptance gates for tomorrow

| Gate | Target | How measured |
|---|---|---|
| **`G1` Zero-touch Color RAWs** | Untouched `{}` recipe (`L30/C50/D50`) beats **Nik 9 Dfine Auto** across all 5 Color RAWs (`ISO 400..32,000`) with zero slider changes: `Sony A7 III ISO 400` acutance `≥ 99%`, `Canon T2i ISO 1600` & `Sony RX1R ISO 6400` crisper midtones + clean shadows, `Nikon D7000 ISO 12,800` clean sky, `Canon R50 ISO 32,000` clean green foliage | `harness/run_mirume_v2.py` + 100% montage inspection |
| **`G2` Zero black pepper / pinpricks** | `Canon R50 ISO 32,000` RAW at untouched `{}` Default has `< 0.5%` dark shadow impulse specks (down from `13–21%` in `v0.2.1`) and shadow OKLab cast `≤ 0.008` (down from `0.030–0.047` in `v0.2.1`) | Crop impulse metric + visual check at 100% & ×3 shadow gain |
| **`G3` 6 Ground-truth charts** | Beats Nik 9 Dfine Auto on all 6 Color & B&W charts (`ISO 1600, 6400, 25600`); monotonic PSNR/smoothness curve across `L ∈ {0, 15, 30, 55, 80, 100}`; at `L80`, `D50` flat-patch noise is within `≤ 1.35×` of `D15` while retaining higher weak-sine MTF | `harness/run_mirume_v2.py` (`metrics_mirume_v3.json`) |
| **`G4` Monochrome & film safety** | Monochrome-sensor RAWs (`Pentax K-3 III Mono`, `Leica M246`) remain `NR = off` (`100%` bit-identical) at `{}`; `Ilford HP5+` film scan keeps `≥ 80%` organic grain at `L30–L55` | `mirume-develop` unit test + 18-case suite |
| **`G5` Strict CPU / GPU parity** | `max_abs_diff ≤ 1/255` (`1.0 LSB`) across all Stage 2A & Stage 5 combinations (luma-only, chroma-only, luma+chroma, clipped dark RAW data, 1-px impulses, noise-aware capture sharpening) | `cargo test -p mirume-develop --locked` (`stage123_parity.rs`) |
| **`G6` `tools/quality` regression check** | No base-ISO sharpness loss or new regressions on the 8 `examples/` RAWs + `examples/online/` (`132 worse / 238 better` baseline in `DEVELOP-QUALITY-HANDOVER.md`) | `tools/quality/quality.py run --modules noise,sharpening` + full `run` |
| **`G7` Latency** | Full 24 MP GPU Stage 2A render `≤ 1.5 s` on Apple M2 Max; `0 ms` Stage 2A cost during Stage 3 tone/color slider drags (`StageCaches` hit) | `results/time_mirume_v2.json` + live app trial |

### 5.2 Interaction with Engine Versioning (`docs/ENGINE-VERSIONING-PLAN.md`)

- `EngineVersion` (`docs/ENGINE-VERSIONING-PLAN.md`) is currently a proposal; `ProcessVersion::V1` (`crates/develop/src/recipe.rs:76`) is the sole shipping engine version and no `Engine 1` reference hashes have been frozen yet.
- Landing `B1–B6` tomorrow upgrades `Engine 1` before reference hashes freeze:
  - **Unedited RAWs (`noise_reduction: None`)** immediately benefit from the zero-touch Smart Auto curve and clean high-ISO shadows.
  - **Existing edited recipes** that explicitly saved `luminance: Some(55..80)` under `v0.2.0`/`v0.2.1` will render somewhat smoother than before (because `v0.2.1` leaked `32.5%` raw noise through `Detail = 50` and ignored `8–16 px` mottle). Because `B5` keeps `30..100` gently sloped (`k_auto..2.35`), `L = 55` (`k ≈ 1.72`) remains natural rather than plastic.

### 5.3 Step-by-step execution order for tomorrow (2026-12-20)

1. **Verify working tree (`2 min`):**
   - Run `git status -s` to confirm `B1–B4` edits in `spatial.rs`, `spatial.wgsl`, `stage123_parity.rs`, and `RUST-ARCHITECTURE.md` are intact (or re-apply `build/dfine-study/b1-b4-working-tree.patch`).
2. **Calibrate `σ_mid` & `σ_b0` across the 18 study cases + 8 `examples/` RAWs (`10 min`):**
   - Dump `NoiseModel::luma_sigma(0.18)`, `NoiseModel::sigma(0, 0.04)`, and `ChromaNoiseModel::pixel_noise_line()` across ISO 200–51,200 to lock the exact constants in `B5` and `B6b`.
3. **Implement `B5` + `B6a` + `B6b` + unit & CPU/GPU parity tests (`Claude Opus delegate` on `crates/develop`):**
   - Implement `effective_luma_sigmas`, `effective_chroma_sigmas`, 1-tap impulse trimming in `nr_band_gain_cpu` / `nr_band_shrink`, and noise-aware `RAW_CAPTURE_SHARPENING` + shadow dark-undershoot cushion.
   - Add unit & GPU/CPU parity tests in `spatial.rs` and `tests/stage123_parity.rs`.
   - Update `docs/RUST-ARCHITECTURE.md` Stage 2 & Stage 3/5 bullets.
4. *(If approved)* **Implement `B7` Easy Mode `"Noise Reduction"` slider (`Claude Sonnet delegate` on `crates/ui`):**
   - Wire single-knob slider in `EasySection::Effects` + EN/DE strings + UI tests (`wave3c_ui.rs`).
5. **Run verification & visual montages (`Claude Sonnet delegate`):**
   - `cargo clippy --workspace --all-targets --locked -- -D warnings`
   - `cargo clippy -p mirume-app --all-targets --features turbojpeg,libraw --locked -- -D warnings`
   - `cargo test --workspace --locked` & `cargo test -p mirume-raw --features libraw --locked`
   - Rebuild release `mirume-quality`: `CARGO_TARGET_DIR=build/target cargo build --release -p mirume-cli --bin mirume-quality --locked`
   - Re-run the 18-case benchmark focusing on **untouched `Default {}`** + `L55` (`Canon R50 ISO 32,000`, `Sony RX1R ISO 6400`, `Canon T2i ISO 1600`, `Sony A7 III ISO 400`, `6 charts`) and regenerate comparison montages + dashboard preview.
   - Run `tools/quality/quality.py run` on `examples/` and check verdicts against `DEVELOP-QUALITY-HANDOVER.md`.
6. **Build preview app & hand over for live user trial:**
   - Run `./scripts/build-app.sh --preview` (`build/Mirume Rust Preview.app`).
   - After user approval, commit with explicit pathspecs (`CLAUDE.md` shared-worktree rule):
     ```sh
     git add crates/develop/src/spatial.rs crates/develop/src/shaders/spatial.wgsl \
             crates/develop/src/params.rs crates/develop/src/cpu.rs crates/develop/src/gpu.rs \
             crates/develop/tests/stage123_parity.rs docs/RUST-ARCHITECTURE.md docs/NOISE-REDUCTION-PLAN.md \
     && git commit -m "..." -- \
             crates/develop/src/spatial.rs crates/develop/src/shaders/spatial.wgsl \
             crates/develop/src/params.rs crates/develop/src/cpu.rs crates/develop/src/gpu.rs \
             crates/develop/tests/stage123_parity.rs docs/RUST-ARCHITECTURE.md docs/NOISE-REDUCTION-PLAN.md
     ```
     *(include `crates/ui/...` paths if `B7` is built).*

---

## 6. Phase 2 Reference (Deferred Post-M8 `ort`): Universal ML `"AI Denoise"`

Full primary-source citations and M2 Max CoreML latency measurements live in `build/dfine-study/07-universal-ml-denoising-research.md` and `08-ml-experiment-notes.md`. Key conclusions preserved here so future sessions do not repeat the audit or ship restricted weights:

### 6.1 Why no existing pretrained checkpoint can be shipped

| Candidate | Code License | Training Data / Weights License | Commercial Status & Technical Fit |
|---|---|---|---|
| **DRUNet / FFDNet** (`KAIR`) | MIT | Trained on **DIV2K** (*academic research only*) + **BSD400** (*non-commercial*) + Waterloo | **Weights excluded** (non-commercial taint). 14.5 s / 24 MP in ORT CoreML. |
| **SCUNet** (`KAIR`) | Apache-2.0 | Same DIV2K + BSD + Waterloo + Flick2K training set | **Weights excluded.** Swin ops fragment into **113 CoreML partitions** (`~13.5 min / 24 MP` on CoreML; CPU fallback only). Over-smooths real foliage & erases film grain. |
| **Restormer** | MIT *(relicensed 2025-10-23)* | Pre-2025 weights released under *Academic Public License*; DIV2K/BSD data | **Weights ambiguous/tainted.** **92 CoreML partitions** (`~20 min / 24 MP`). Unusable. |
| **SwinIR / HAT** | Apache-2.0 / MIT | DIV2K + BSD + Flickr2K | **Weights excluded** + transformer tile latency unusable at 24–60 MP. |
| **NAFNet-SIDD** | MIT | **SIDD** (MIT-licensed!) | **Legally clean**, `6.2 s / 24 MP` (`width32`), **but fails universality**: blind smartphone-only prior scored `33.6 dB` at ISO 1600 (worse than noisy `34.0 dB`), wiped 3–4 px sines (`MTF 0.02`), and hallucinated `11×` color blotches on B&W. |
| **RawNIND** | GPL-3.0 | Dataset CC BY-SA 4.0; weights dual `"GPL3 + CC-BY-4.0"` | Code is **GPL-3.0** (forbidden); dual-license wording on weights requires written author confirmation. |
| **LED / Nagi / DND** | Various | **CC BY-NC 4.0** / non-commercial | **Excluded outright.** |
| **Intel OIDN v2** | **Apache-2.0** | Weights Apache-2.0, trained on path-traced Monte Carlo renders | **Clean architecture & training Reference**, wrong noise domain out of the box. |

### 6.2 How to build Mirume's own camera-agnostic `"AI Denoise"` (Post-`ort`)

When `ort` lands in `crates/ml` (`docs/rust-research/07-on-device-ml.md`), if an opt-in `"AI Denoise"` toggle is desired for extreme ISO (`25,600+`) rescues:

1. **Pipeline placement (Stage 2A, post-demosaic linear RGB + noise map):**
   - Takes 6 channels `[√R, √G, √B, σ_R(y), σ_G(y), σ_B(y)]` in scene-linear working RGB right after Stage 1 lens correction (`cpu.rs:908`).
   - Works identically on Bayer RAW, X-Trans RAW, Monochrome RAW, Linear DNG, and 16-bit TIFF/JPEG (unlike Bayer-only Adobe/DxO denoisers), while losing `0.000` MS-SSIM vs pre-demosaic Bayer networks (RawNIND: `0.930` linear RGB vs `0.930` Bayer).
2. **Why our own small model will NOT suffer from limited-camera training bias:**
   - Camera specificity (`black level`, `white balance`, `color matrix`, `CFA pattern`, `shot + read noise slope`) is **already normalized away** by `crates/raw` + `NoiseModel` (`σ(y)`) before the network sees a pixel!
   - By keeping the network small and purely convolutional (**OIDN-style 4-stage Conv U-Net, `0.92M` parameters, `1.8 MB` FP16**, `~36 px` local receptive field, **1 single CoreML partition**, **`1.1 s / 24 MP` on M2 Max GPU** and `< 0.1 s` for the visible 100% viewport), the network learns *local edge geometry vs calibrated noise*, not high-level object semantics — so it cannot hallucinate fake foliage or erase film grain like `30M+` parameter Swin/Restormer models.
   - Training data requires **zero proprietary camera zoo**: take diverse 4×-downsampled CC0 photos (converting any clean photo into mathematical `σ = 0` ground truth) plus CC0 RAWs from `raw.pixls.us`, synthesize randomized physical Poisson-Gaussian `(shot, read)` noise + randomized WB + randomized color matrices *before* passing through Mirume's own Bayer / X-Trans / Monochrome demosaicers. Every training step simulates a brand-new virtual camera sensor.
3. **Instant 120 Hz sliders via cached 5-band à-trous residual re-injection:**
   - Run the ONNX network **once** in the background (cached as `I_ai` in `Stage2a`, keyed by source + Stage 1 optics, **not** by slider values).
   - Decompose the removed noise residual `Δ = I_in − I_ai` into our existing 5-band à-trous pyramid; `Luminance NR`, `Color NR`, and `NR Detail` mix bands of `Δ` back at **120 Hz** with zero neural re-runs.
