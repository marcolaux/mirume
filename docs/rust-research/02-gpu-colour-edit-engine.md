# 02 — GPU rendering, colour management and the edit engine

Research for the Rust rewrite, 2026-12-12. Versions and dates are from crates.io, GitHub or upstream changelogs as seen today unless marked **(unverified)**.

## 1. Requirements: what Core Image does for the Swift app today

From `docs/DEVELOP.md`, `KernelLibrary.swift` (≈45 Metal kernels), `DevelopEngine*.swift`, `ExportRenderer.swift` and `MirumeMedia/Log/`:

- **Lazy graph with ROI and caching.** `CIImage` graphs are pulled tile-wise for the visible rect only, intermediates are cached automatically (`cacheIntermediates`), with explicit cuts via `insertingTiledIntermediate()`, bounded by `memoryTarget` (512 MB worked best). Measured lesson: local operators recomputed at full frame dominate drag cost (WB with dehaze and clarity on: 83–100 ms p95), and whole-frame ROIs from perspective and Lanczos filters blew memory (575 MB request, 11 GB peaks). The rewrite owns all of this.
- **RAW hooks.** `CIRAWFilter` with WB/exposure before the matrix (kept there: ≤7.5 ms p95 because the demosaic is cached), `linearSpaceFilter` for highlights/shadows before the decoder's tone curve, extended range above 1.0, highlight recovery, vendor lens correction, NR, moiré. The raw-decode researcher must replace the decoder; this engine must expose the equivalent hook (scene-linear camera RGB before the look).
- **Kernels the app wrote:** fused pointwise `develop` (tone, levels, RGB/luma curves via 1-D LUTs, 3-way colour balance, OKLab hue editor via a CPU-baked hue LUT, B&W mixer), `hdrTone` (base-relative highlights/shadows), dehaze (dark channel), clarity/structure (multi-scale, edge-aware à-trous plus a three-kernel guided filter), adaptive tone, tonality protection, sharpen and fringe, lens warp per channel, homography warp, falloff, grain (three octaves, seeded in image space), vignette, burn edges, toning, masks (range, bell, similarity), layer blend, heal compose, frequency-separation smoothing, clip warning, focus peaking, zone display.
- **Built-ins used:** `CIColorCurves`, `CIColorCube` (LUT stack of up to four, plus 20 film-simulation cubes), gradients, `CIBlendWithMask`, `CIEdgePreserveUpsample` (guided upsampling of low-resolution masks and local bases), distance-gradient feathering, Lanczos scale, `CIAreaHistogram` (256 bins from a 512 px proxy, 0.3–0.5 ms), `CIAreaAverage/MinMax`, `CINoiseReduction`, `CIUnsharpMask`.
- **Output.** `CAMetalLayer` RGBA16Float, extended linear Display P3, EDR headroom; export through `CIContext.write{JPEG,HEIF,HEIF10,TIFF,PNG}` with ICC, EXIF/GPS/IPTC copy and HDR gain maps.
- **LOG.** Analytic curves for 11 profiles (Apple Log/Log 2, S-Log3 in two gamuts, S-Log2, V-Log, C-Log3, D-Log, D-Log M, N-Log, F-Log2) plus `.cube` loading, domain detection and adaptation, applied display-only.
- **Budgets to keep:** ≤16 ms slider-to-photon at a 5K viewport, ≤150 ms settled, histogram ≤1 ms, one fused pointwise pass per frame.

## 2. Candidates

### 2.1 GPU API

| Option | Version / date | Licence | For | Against |
|---|---|---|---|---|
| **wgpu** | 31.0.1, 2026-12-04 (v27 2025-10, v28 2025-12, v29 2026-03, v30 2026-07, v31 2026-12: a breaking major every 3–5 months) | MIT/Apache-2.0 | Metal, DX12, Vulkan, GL, WebGPU from one API; compute, storage textures, `SHADER_F16`, `FLOAT32_FILTERABLE`, timestamp queries; **v30 added surface colour spaces** (scRGB, Extended Display P3, PQ, HLG) and `Surface::display_hdr_info` (EDR headroom, nits); v31 adds `SurfaceColorSpace::PassThrough`; `create_texture_from_hal`, DMA-BUF import (v30), D3D12 shared handles; passthrough MSL/metallib/SPIR-V/DXIL shaders | `PipelineCache` is Vulkan-only (Metal and DX12 unimplemented); `EXTERNAL_TEXTURE` only on DX12 and Metal; frequent breaking majors; validation overhead; no texture sampling in 64-bit floats |
| Native per platform (`objc2-metal` 0.3.2, `windows` 0.101.0, `ash`) | various | permissive | Full control (Metal 4, IOSurface, MPS) | Three engines and three shader dialects to maintain; no shared test path |
| Vulkan-only: `ash` 0.38.0 (2024-04-01, Vulkan 1.3.281) or `vulkano` 0.35.2 (2025-08-16), MoltenVK on macOS | — | MIT/Apache | vkdt proves the model; real pipeline caches; no wgpu churn | `ash` has not released in 2.5 years; MoltenVK adds a translation layer and EDR through it is **(unverified)**; iPad/Android are still separate stories |
| CubeCL 0.11.4 (2026-11-30) | — | MIT/Apache | One `#[cube]` Rust kernel runs on wgpu, CUDA, HIP and CPU (`cargo test` without a GPU) | Built for ML tensors: its README never mentions textures or samplers, so no hardware bilinear filtering or 3-D LUT sampling **(unverified)**; JIT |

Texture limits that matter: wgpu-hal reports 16384² on every Apple GPU from Apple3 up (32768 on Apple10), and `D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION` (16384) on DX12. A 100 MP frame (GFX100: 11648×8736) fits in one texture, but an RGBA16F copy of it is 814 MB, and pixel-shift frames (≈23000 px) do not fit at all. **Tiling is therefore mandatory, not an optimisation.**

### 2.2 Shader language and modularity

| Option | Version / date | Licence | Notes |
|---|---|---|---|
| **WGSL via naga** (built into wgpu) | naga 31.0.1 | MIT/Apache | Translates to MSL, HLSL and SPIR-V at pipeline creation. Has `f16`, subgroups, storage textures. No modules, generics or includes. |
| naga_oil | 0.23.0, 2026-07-14 | MIT/Apache | Bevy's `#import` and `#ifdef` composer, tied to Bevy's naga version. |
| **wesl** (WGSL Extended) | 0.6.0, 2026-10-04 | MIT/Apache | Imports, `@if` conditional compilation, Cargo shader packages. Runs at build time or runtime. Generics are only planned; status page dated 2026-05. |
| rust-gpu (`spirv-builder`) | 0.11.0, 2026-10-13 | MIT/Apache | Rust to SPIR-V, so one kernel crate could also run on the CPU. Its README still says "not yet production-ready". On Metal it needs SPIR-V → naga → MSL. |
| Slang (`shader-slang` 0.1.0 2025-07; compiler v2026.24, 2026-12-11) | — | Apache-2.0 with LLVM exception | Modules, generics, and WGSL/SPIR-V/MSL/HLSL plus C++ CPU targets from one source. Adds a C++ toolchain dependency, and the Rust bindings are thin. |

### 2.3 Image-processing building blocks and reference engines

| Project | Licence | Reusable? |
|---|---|---|
| vkdt (C/GLSL Vulkan DAG; 2.0.0 on 2026-12-05) | BSD-2 per file; its `OpenDRT` module is **GPL-3** | Yes, with attribution, after a per-module licence check. Modules: `llap` (local Laplacian), `guided`, `dehaze`, `denoise`, `deconv`, `inpaint`, `grain`, `lens`, `hist`, `okgmtclp`, `mipmap`, `filmsim`. The best permissive design reference: one compute shader per node, one big allocation, graph-driven ROI. |
| darktable, Ansel, RawTherapee, ART | GPL-3 | Read the papers they cite, not their code. darktable's pixelpipe (`modify_roi_in/out`, tiling with overlap, hash-keyed pipe cache) is the canonical ROI design. |
| RapidRAW (Rust, wgpu, WGSL) | **AGPL-3** | No. It is the closest analogue, so it is useful only as proof that wgpu is fast enough. |
| Graphite | Apache-2.0 | Rust node graph on wgpu; ideas only (it targets vector and raster art). |
| Halide v22.1.0 (2026-10-31) | MIT | The reference local-Laplacian and bilateral-grid apps; ahead-of-time Metal, Vulkan, D3D12, CPU. Its runtime owns the device, so it is hard to mix with wgpu. Inspiration only. |
| vello 0.12.1 / vello_cpu 0.5.0 (2026-12-07) | MIT/Apache | 2-D vector rasteriser on wgpu 30. Good for **rasterising brush strokes and gradient masks** at any scale on the GPU. |
| image 0.25.10, imageproc 0.27.0, kornia-image 0.2.0 | MIT/Apache | CPU containers and tests only; 8/16-bit oriented, not a pipeline. photon-rs 0.3.3 is 8-bit and WASM-oriented: no. |
| libblur 0.24.4, pic-scale 0.7.16, fast_image_resize 6.2.0 | BSD/Apache, MIT/Apache | SIMD CPU blur and resampling for the reference path and thumbnails. |

### 2.4 Colour management

| Crate | Version / date | Licence | Notes |
|---|---|---|---|
| **moxcms** | 0.9.3, 2026-12-11 | BSD-3/Apache | Pure Rust ICC (matrix-shaper, LUT-based, CMYK, up to 16 inks), CICP, `extended_range` feature, SIMD (NEON, AVX2, AVX-512). Includes Oklab, Jzazbz, ICtCp and darktable UCS. Already used by `image`, `jxl-oxide` and `gainforge`. |
| lcms2 (Little CMS 2 bindings) | 6.3.0, 2026-11-18; upstream lcms 2.20 on 2026-10-31 | MIT | The industry reference, C dependency. Which lcms version the crate bundles is **(unverified)**. |
| qcms | 0.3.0, 2024-01 | MIT | Firefox's; display-oriented, limited, stale. |
| kolor | 0.1.9, 2023-04 | MIT/Apache | Stale. |
| palette | 0.7.7, 2026-08 | MIT/Apache | Typed colour maths; CPU only. |
| ocio-rs | 0.5.0, 2026-11-30 | BSD-3 | Builds OpenColorIO 2.6.0 (C++17). OCIO emits GLSL, HLSL or MSL, not WGSL **(unverified)**, so its transforms would be baked to LUTs or translated through naga's GLSL front end. |

### 2.5 Export encoders and metadata

| Format | Choice | Version / date | Licence |
|---|---|---|---|
| JPEG | **jpegli** (google/jpegli, C++, no tagged release; last push 2026-11-18) through our own bindgen. The `jpegli`/`jpegli-sys` crates are stale (0.1.0, 2024). `jpegli-rs` 0.12.0 is **AGPL**: avoid. | — | BSD-3 |
| JPEG (fallback) | mozjpeg crate 0.10.13 (2025-02-18); pure-Rust mozjpeg-rs 0.9.2 (2026-04-17, quality **unverified**) | — | IJG/BSD |
| AVIF 10/12-bit | libavif 1.4.2 via `libavif-sys` 0.18.0 (2026-11-13) with libaom 3.15.3 or SVT-AV1; `ravif` 0.13.0 (rav1e) as a pure-Rust fallback | — | BSD-2 / BSD-3 |
| HEIC | Platform encoders: ImageIO on Apple; Windows Imaging Component with the HEVC extension **(unverified)**. libheif 1.23.7 (LGPL-3) + kvazaar (BSD) is possible; **x265 is GPL**, and HEVC patent pools apply. | — | — |
| JPEG XL | libjxl 0.13.0 (2026-11-11) through our own bindgen. `jpegxl-sys`/`jpegxl-rs` are **GPL-3**, and `jxl-encoder`/`zenjxl` are **AGPL**: avoid all four. | — | BSD-3 |
| TIFF 16-bit | `tiff` 0.11.3 (2026-02-10); the ICC tag 34675 is written by hand **(unverified)** | — | MIT |
| PNG 16-bit | `png` 0.18.1 (2026-02-14): iCCP, cICP | — | MIT/Apache |
| Gain maps | `ultrahdr-core` 0.6.0 (2026-07-24) for the ISO 21496-1 maths and metadata; libultrahdr v1.4.x through `ultrahdr-sys` 0.1.5 (2026-04-29) | — | Apache-2.0. Do **not** use `ultrahdr-rs`: it pulls in AGPL `zenjpeg`. |
| Metadata | `img-parts` 0.4.2 (insert EXIF/ICC/XMP segments), `little_exif` 0.6.23 (write), `kamadak-exif` 0.6.2 (read), `xmp_toolkit` 1.12.1 | — | MIT/Apache/BSD |

## 3. Recommendation

**GPU API. Primary: wgpu**, pinned to one major for the whole app (30.x today: egui-wgpu 0.38, vello 0.12, bevy 0.20 and Slint 1.19 are all on ^30; iced_wgpu 0.14 is still on ^27). Move to 31 when the UI stack does.
- *Speed:* the cost is in memory bandwidth and the graph design, not in the API layer. RapidRAW shows a wgpu/WGSL editor is fast.
- *Clean:* one code path on every backend, and lavapipe/WARP make GPU tests runnable in CI.
- *Escape hatches:* `as_hal` to reach the native layer (`CAMetalLayer`, IOSurface import, CAEDRMetadata), and passthrough metallib/DXIL for the hottest kernels if naga's output is slow.

**Fallback: ash + Vulkan everywhere with MoltenVK** (vkdt's model), keeping the same WGSL through naga's SPIR-V output, so a switch does not rewrite the shaders.

**Shaders. Primary: WGSL, modularised with wesl at build time.** Hot kernels are generated as specialised variants (constants and overrides), so no runtime string surgery is needed. **Fallback: naga_oil.** Slang stays on the watch list: it is the only option that gives one source for GPU and CPU, but at the price of a C++ toolchain.

**Graph architecture (our own; nothing reusable exists in Rust).**
1. **The recipe compiles to a DAG of nodes.** Each node declares what it does: `pointwise`, `local(radius in source px)`, `global-stat`, `warp(inverse map + ROI bound)` or `frame-relative` (computed on a whole-image proxy). Pointwise nodes between cuts are **fused into one generated WGSL kernel**, as the Swift `develop` kernel is.
2. **Three caches, keyed by the hash of upstream parameters.**
   - (a) The *source pyramid*: demosaiced scene-linear RGBA16F at 1, ½, ¼… in 512² tiles with halos, LRU within a VRAM budget (about 1.5 GB desktop, 600 MB on iPad).
   - (b) The *post-optics* tile cache: the only cut that measurably paid off in Swift.
   - (c) *Frame-relative guides*: local-tone, dehaze and clarity bases, masks and histograms, all computed once on a 1–2K whole-frame proxy and applied at full resolution with guided upsampling. This removes the full-frame recompute that dominated the Swift numbers.
3. **ROI.** Each frame computes the visible rect at display resolution. ROI propagates backwards through the nodes (halo expansion for local nodes, an inverse-mapped bounding box for warps) and picks the pyramid level at or above the needed scale. The 100% view and the export run the **same tiles and the same kernels**. Fit view differs only in pyramid level, and frame-relative operators are scale-invariant by construction, so fit, 100% and export match visually. Bit-identity holds only between the 100% view and the export.
4. **Interactive vs settled**, as in Swift: drags skip the detail stage below 50% zoom; the settled pass is at full quality, plus the histogram (a compute shader with workgroup-local atomics, read back at about 4 KB) and the thumbnail.
5. **Formats.** Intermediates RGBA16F; statistics and guided-filter moments in f32 storage buffers; 3-D LUTs as RGBA16F 3-D textures with **tetrahedral interpolation in the shader** (four `textureLoad` calls), better than Core Image's `CIColorCube`; masks R16F/R8.
6. **CPU reference path:** a separate plain-Rust implementation of every node (rayon + `wide`), used as the test oracle and for headless export when no adapter exists. GPU and CPU share the *parameter baking* (curves, hue LUTs, matrices, homographies) in one Rust crate, not the kernel code. Tolerance tests compare them at ≤2e-3. **Fallback:** rust-gpu shared kernels once it is production-ready.

**Colour.**
- **Working space: scene-linear Rec.2020, D65**, with 1.0 = diffuse white and 0.18 = mid-grey; negatives and values above 1 are kept.
  - Why Rec.2020 and not ACEScg: it is close to ACEScg (AP1) without the D60 adaptation, and it is the native space of HDR10/HLG and of log-video gamuts after their matrix.
  - Why not ProPhoto: its D50 white needs a CAT, and it has imaginary primaries.
  - Perceptual tools run in OKLab, or darktable UCS where saturation behaviour matters.
- **A display rendering transform is a first-class node:** a sigmoid or AgX-style tone scale with an HDR-headroom parameter, then gamut compression (ACES 2.0 reference gamut compression is Apache-2.0). It is our own; OpenDRT is GPL-3.
- **ICC: moxcms primary, lcms2 fallback and cross-check.** Display transforms are baked to a 65³ LUT and applied in the final blit only where the OS does not colour-manage (§5).
- **Log curves:** analytic WGSL ports of the vendor whitepapers (port `LogCurve.swift`), unit-tested against colour-science (BSD-3) values.
- **OCIO:** optional, later, through ocio-rs.

**HDR output:** wgpu 30+ surface colour spaces — `ExtendedSrgbLinear` (or `ExtendedDisplayP3` on Metal) with RGBA16F — plus `display_hdr_info().tone_map_headroom()` per frame. Gain-map export: render SDR and HDR from the same graph (two display transforms), derive the map with `ultrahdr-core` maths, and write it with libultrahdr (JPEG), libavif (AVIF), libjxl (JPEG XL) or ImageIO (HEIC on Apple).

**Encoders:** jpegli, AVIF through libavif, TIFF/PNG in pure Rust, JPEG XL through libjxl, HEIC through OS encoders only. All write ICC and copy EXIF/XMP. All take 16-bit or float input from a tiled GPU readback, streamed by row band, so a 100 MP export never holds two full float frames.

## 4. Algorithms to implement ourselves

| Tool | Algorithm | Reference |
|---|---|---|
| Clarity / structure / highlight-shadow | Fast local Laplacian (best halo-free quality); guided filter for edge-aware bases; bilateral grid as the fast fallback | Paris, Hasinoff & Kautz 2011; Aubry et al. 2014 "Fast Local Laplacian Filters"; He, Sun & Tang 2013 (guided filter) and He & Sun 2015 (fast guided filter); Chen, Paris & Durand 2007 (bilateral grid); vkdt `llap` (BSD-2) |
| Guided upsampling of masks and bases | Bilateral guided upsampling (replaces `CIEdgePreserveUpsample`) | Chen et al. 2016 (SIGGRAPH Asia); Kopf et al. 2007 |
| Dehaze | Dark channel prior + guided refinement on the proxy | He, Sun & Tang 2009 |
| Edge-avoiding pyramids (structure tools) | À-trous with edge stops (already used in Swift) | Dammertz et al. 2010 (HPG) |
| Noise reduction | Variance-stabilised (generalised Anscombe) wavelet or NLM for luminance, chroma at low resolution; an ML denoiser is out of scope here | Mäkitalo & Foi 2013; Buades et al. 2005; BM3D (Dabov 2007) too slow |
| Capture sharpening | Richardson–Lucy deconvolution, few iterations, plus threshold USM with halo clamp | RL 1972/74; vkdt `deconv` |
| Grain | Procedural multi-octave grain seeded in image space (keep the Swift model); physically based grain for "film" mode | Newson, Delon & Galerne 2017 (IPOL) |
| Lens distortion / CA / vignette | Per-channel radial polynomial (ptlens/Adobe WarpRectilinear models), inverse-mapped warp with an exact ROI | DNG 1.7 opcodes; lensfun **LGPL-3** library and **CC-BY-SA** database: link dynamically or parse the data only, after legal review |
| Keystone / upright | Homography from guides; automatic upright from line segments | Hartley & Zisserman; Lee et al. 2012 (CVPR) — check Adobe patents |
| Heal / clone | Clone: offset blend. Heal: Poisson/membrane blend (multigrid on GPU); content-aware: PatchMatch on the proxy | Pérez et al. 2003; Farbman et al. 2009 (mean-value cloning); Barnes et al. 2009 — PatchMatch is patented **(unverified expiry)** |
| Mask feathering | Jump-flooding distance transform on GPU, exact EDT on CPU | Rong & Tan 2006; Felzenszwalb & Huttenlocher 2012 |
| Brush and gradient masks | Analytic gradients in shader; strokes rasterised with vello at render scale | vello |
| 3-D LUTs | Tetrahedral interpolation | Kasson et al. 1995 (JEI) |
| Hue editor / colour balance | OKLab/OKLCh hue sectors (keep the Swift design); darktable UCS for saturation | Ottosson 2020; Pierre 2022 (dt UCS, also in moxcms) |
| Highlight reconstruction | Opposed-channel inpainting before the matrix, segmentation-based as future work | darktable's papers and notes only (its code is GPL) |
| Histogram / statistics | Workgroup-privatised atomics, subgroup reductions | — |
| Export resampling | EWA/Lanczos-3 with linear-light downscale | pic-scale; GPU compute |

## 5. Per-platform gaps

- **macOS.** wgpu 30 configures `CAMetalLayer` with extended linear sRGB or Display P3 and sets `wantsExtendedDynamicRangeContent`. ColorSync then applies the user's display ICC, so no ICC work is needed on screen. Gaps:
  - Headroom changes with brightness. Poll `display_hdr_info` per frame or observe the screen-parameter notification.
  - CAEDRMetadata and reference modes need `objc2-quartz-core` 0.3.2 through `as_hal`.
  - The canvas should be its **own sublayer** (wgpu `SurfaceTargetUnsafe::CoreAnimationLayer`), so the canvas can be EDR while the UI stays SDR.
- **Windows.**
  - Advanced Color (HDR, or SDR displays with auto colour management on Windows 11 22H2+): use an FP16 scRGB swapchain (`ExtendedSrgbLinear` on DX12). DWM colour-manages it. On HDR displays 1.0 = 80 nits, so scale by `SdrWhiteLevelInNits/80` (`DISPLAYCONFIG_SDR_WHITE_LEVEL`).
  - Plain SDR: DWM does nothing, so **we must apply the display profile ourselves**. Get it per monitor with `ColorProfileGetDisplayDefault` (Wcs* APIs miss advanced-colour profiles; `GetICMProfile` misbehaves on Windows 11), convert with moxcms, and apply a 3-D LUT in the blit.
  - A window straddling two displays gets the main display's treatment only.
- **Linux.**
  - Wayland `wp_color_management_v1` is in wayland-protocols since 1.41 (Feb 2025), revised in 1.47 (Dec 2025).
  - Mesa 25.1+ Vulkan WSI exposes `VK_EXT_swapchain_colorspace`/HDR metadata on it. KWin and GNOME 50 implement it; whether the Mesa WSI is on the final `wp_` version is **(unverified)**. NVIDIA's proprietary driver support was reported missing **(unverified now)**.
  - wgpu's Vulkan colour spaces are "driver/platform-dependent". X11 has no HDR.
  - Display ICC: the `_ICC_PROFILE` atom or colord D-Bus on X11; the output's image description (`icc_file`) under the Wayland protocol. Fallback is SDR plus our LUT.
- **iPadOS/iOS:** wgpu Metal works; EDR on iOS 16+; 16384² textures. Memory (jetsam) forces small tile budgets, and float32 filtering is optional on Apple7/8.
- **Android:** Vulkan backend, wide driver variance. `PipelineCache` actually helps here. HDR surfaces depend on the device. Treat it as a viewer first.

## 6. Constraints on other areas

1. **wgpu major version is a shared pin.** The UI framework, any wgpu-based ML runtime (burn/CubeCL) and this engine must agree, or the canvas must be a separate native surface with its own device. That second route is recommended either way, so the UI can stay SDR while the canvas runs EDR. The UI framework must allow hosting a child `CAMetalLayer`, HWND swapchain or Wayland subsurface, plus input over it.
2. **RAW decode** must deliver **camera-native linear RGB before white balance** (WB is applied pre-matrix in our graph, as Swift found more correct), as f16 or f32. With it:
   - black and white levels and per-channel clip points (for highlight reconstruction);
   - camera→XYZ matrices for two illuminants, and the as-shot neutral;
   - DNG opcodes and vendor lens data as *parameters*, never baked in;
   - orientation as metadata.

   Demosaic should be a GPU node, whoever owns it, so the source pyramid can be built on the GPU.
3. **Video decode** must hand over GPU textures without a CPU copy:
   - IOSurface → MTLTexture on Apple;
   - a D3D12 shared handle on Windows;
   - DMA-BUF on Linux;

   all imported through `create_texture_from_hal`. Formats are NV12/P010 or RGBA16F, with CICP tags (primaries, transfer, matrix, range) so log detection and the display-only LOG shader stay correct.
4. **ML masks** arrive as R8/R16F at proxy resolution, in normalised coordinates of the oriented, lens-corrected, pre-crop source frame (the Swift convention). The engine supplies a ≤1024 px display-referred sRGB proxy as model input.
5. **Colour convention everywhere:** scene-linear Rec.2020 D65, 1.0 = diffuse white, unpremultiplied. Thumbnails are encoded display-referred with an embedded ICC.

## 7. Spikes

1. **Fused pointwise throughput.** A generated WGSL `develop` kernel (curves, 3-way balance, OKLab hue LUT, tetrahedral 65³ LUT) on 100 MP RGBA16F, on an M2 Max-class GPU and a mid-range Windows GPU. **Pass:** ≤6 ms for a 3456×2160 viewport, ≤60 ms for the full 100 MP frame.
2. **Drag with local tone.** A 45 MP linear base: guided filter plus local Laplacian on a 1536 px proxy, guided upsample, 100% and fit views, every slider varied per frame. **Pass:** slider-to-present p95 ≤16.7 ms at fit and at 100%, peak process memory ≤3 GB (Swift: 5.3–6.2 GB).
3. **EDR/HDR surface inside the chosen UI shell.** wgpu 30 with `ExtendedSrgbLinear` on a sublayer or child surface, on macOS, Windows HDR, Windows SDR+ACM and KDE Wayland. **Pass:**
   - a 4× ramp shows above-SDR-white highlights while the UI stays SDR;
   - with a custom display ICC, patches match ColorSync/Photoshop within ΔE00 ≤1 (colorimeter or screen-capture comparison).
4. **Pipeline compile and stutter.** Create about 60 compute pipelines at launch on Metal, DX12 and Vulkan. **Pass:** ≤1.5 s cold in the background, ≤200 ms warm, and zero frames >16.7 ms on the first drag of every slider.
5. **CPU/GPU and tile parity.** Five nodes (develop, Gaussian, guided filter, LUT, lens warp) in WGSL and in Rust. **Pass:**
   - max |Δ| ≤2e-3 on Metal, DX12, Vulkan and lavapipe in CI;
   - a tiled export equals an untiled render bit-for-bit on the same backend.
6. **Export.** A 45 MP 16-bit render through jpegli q90, AVIF 10-bit with an ISO 21496-1 gain map, TIFF16, PNG16 and JPEG XL. **Pass:**
   - ICC and EXIF survive (exiftool);
   - the gain-map files show HDR in Chrome and macOS Preview;
   - jpegli finishes in ≤1.5 s on 8 cores;
   - peak memory ≤2× one RGBA16F frame.

## 8. Sources

- wgpu changelog (v27–v31, surface colour spaces, `display_hdr_info`, PassThrough, DMA-BUF, external textures): https://github.com/gfx-rs/wgpu/blob/trunk/CHANGELOG.md
- wgpu feature docs (PIPELINE_CACHE Vulkan-only, EXTERNAL_TEXTURE, FLOAT32_FILTERABLE, SHADER_F16): https://github.com/gfx-rs/wgpu/blob/trunk/wgpu-types/src/features.rs
- wgpu-hal Metal limits: https://github.com/gfx-rs/wgpu/blob/trunk/wgpu-hal/src/metal/adapter.rs
- crates.io API for every version and licence quoted: https://crates.io/crates/{wgpu,naga_oil,wesl,spirv-builder,cubecl,moxcms,lcms2,qcms,kolor,palette,ocio-rs,image,imageproc,vello,libavif-sys,ravif,libheif-rs,jpegxl-sys,jpegli-rs,mozjpeg,mozjpeg-rs,tiff,png,img-parts,little_exif,ultrahdr-core,ultrahdr-rs,ultrahdr-sys,egui-wgpu,iced_wgpu,slint,bevy_render}
- wesl-rs: https://github.com/wgsl-tooling-wg/wesl-rs
- rust-gpu: https://github.com/Rust-GPU/rust-gpu
- CubeCL: https://github.com/tracel-ai/cubecl
- Slang: https://github.com/shader-slang/slang
- vkdt (pipe readme, modules): https://github.com/hanatos/vkdt/tree/master/src/pipe
- RapidRAW (AGPL-3): https://github.com/CyberTimon/RapidRAW
- Halide: https://github.com/halide/Halide
- moxcms: https://github.com/awxkee/moxcms
- Little CMS: https://github.com/mm2/Little-CMS
- OpenColorIO: https://github.com/AcademySoftwareFoundation/OpenColorIO
- ACES output: https://github.com/aces-aswf/aces-output
- OpenDRT (GPL-3): https://github.com/jedypod/open-display-transform
- Windows Advanced Color: https://learn.microsoft.com/en-us/windows/win32/direct3darticles/high-dynamic-range
- ColorProfileGetDisplayDefault: https://learn.microsoft.com/en-us/windows/win32/api/icm/nf-icm-colorprofilegetdisplaydefault
- Wayland protocols 1.47: https://phoronix.com/news/Wayland-Protocols-1.47
- Collabora on Wayland colour management: https://www.collabora.com/news-and-blog/news-and-events/12-years-of-incubating-wayland-color-management.html
- Mesa WSI MR: https://gitlab.freedesktop.org/mesa/mesa/-/merge_requests/32038
- NVIDIA forum: https://forums.developer.nvidia.com/t/wayland-color-management-protocol-not-yet-supported-by-nvidia-driver/338444
- Ultra HDR v1.1: https://developer.android.com/media/platform/hdr-image-format
- Adobe gain map: https://helpx.adobe.com/camera-raw/using/gain-map.html
- libultrahdr: https://github.com/google/libultrahdr
- imazen ultrahdr: https://github.com/imazen/ultrahdr
- libavif: https://github.com/AOMediaCodec/libavif
- libheif (x265 GPL note): https://github.com/strukturag/libheif
- libjxl: https://github.com/libjxl/libjxl
- jpegli: https://github.com/google/jpegli
- lensfun (LGPL-3): https://github.com/lensfun/lensfun
- Fast Local Laplacian Filters: https://people.csail.mit.edu/sparis/publi/2014/tog/Aubry_14-Fast_Local_Laplacian_Filters.pdf
- Guided filter: http://kaiminghe.com/eccv10/
- Bilateral guided upsampling: https://people.csail.mit.edu/hasinoff/pubs/ChenEtAl16-bgu.pdf
- Film grain (IPOL): https://www.ipol.im/pub/art/2017/192/
- OKLab: https://bottosson.github.io/posts/oklab/
