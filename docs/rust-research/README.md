# Rust rewrite — library research

Researched 2026-12-12 by nine parallel agents, one per area. Each report lists
candidates, a recommendation with a fallback, spikes with pass/fail numbers, and
sources. Nothing was built or measured: every performance figure in these
reports is a target for a spike, not a result.

Scope assumed: macOS, Windows and Linux first. Each report has a short note on
iPadOS/iOS/Android.

## Reports

| # | Area | Report | Model |
|---|---|---|---|
| 01 | UI framework and app shell | [01-ui-framework.md](01-ui-framework.md) | Fable |
| 02 | GPU, colour, edit engine | [02-gpu-colour-edit-engine.md](02-gpu-colour-edit-engine.md) | Opus |
| 03 | Video decode and playback | [03-video.md](03-video.md) | Fable |
| 04 | RAW, stills, metadata, XMP | [04-raw-stills-metadata.md](04-raw-stills-metadata.md) | Opus |
| 05 | Persistence | [05-persistence.md](05-persistence.md) | Sonnet |
| 06 | Filesystem, ingest, concurrency | [06-filesystem-ingest.md](06-filesystem-ingest.md) | Sonnet |
| 07 | On-device ML | [07-on-device-ml.md](07-on-device-ml.md) | Opus |
| 08 | Packaging, signing, updates | [08-packaging-distribution.md](08-packaging-distribution.md) | Sonnet |
| 09 | Foundation crates | [09-foundation-crates.md](09-foundation-crates.md) | Haiku |
| 10 | LightCraft's GPU develop pipeline, measured on synthetic images: vendor named parts, do not depend | [10-lightcraft.md](10-lightcraft.md) | Opus |

## Recommended stack

Versions are the newest on crates.io on 2026-12-12, checked a second time after
the agents finished.

| Area | Primary | Fallback |
|---|---|---|
| UI chrome | `egui` 0.38 in the "direct" layout: our window, device and swapchain, egui composited on top (changed after the toolkit comparison, see `docs/RUST-REWRITE-PLAN.md`) | `gpui` 0.3.0 + `gpui-component` 0.13.0 |
| Grid, viewer, canvas | Our own wgpu renderers in UI-independent crates, drawn into our own swapchain | Same, hosted through GPUI's `NativeView` |
| GPU API | `wgpu` 31.0.1 (see "Where the reports disagree") | `ash` + MoltenVK |
| Shaders | WGSL, modular with `wesl` 0.6.0 | `naga_oil` 0.23.0 |
| Edit graph | Our own: fused pointwise kernels, tiles, region of interest, CPU reference path for tests | — |
| Colour | Scene-linear Rec.2020 working space, `moxcms` 0.9.3 for ICC | `lcms2` |
| Video | Our own player on FFmpeg 9.1 (LGPL, dynamic) through `ffmpeg-next` 9.1.0, hardware frames imported into wgpu per OS, `cpal` 0.18.2 for audio | OS decoders only (VideoToolbox, Media Foundation, GStreamer) |
| RAW decode | LibRaw (CDDL option) in a sandboxed worker process | `rawler` 0.8.0 (LGPL-2.1) |
| RAW rendering | Apple's engine on Apple platforms at launch, our GPU pipeline elsewhere | Our pipeline everywhere |
| Previews and EXIF | Our own bounded-prefix preview locator, `kamadak-exif` 0.6.2 | `nom-exif` 3.8.0 |
| XMP sidecars | `xmp_toolkit` 1.12.1 | `quick-xml`, editing only our properties |
| Database | `rusqlite` 0.44.0, one writer thread, reader pool, our own change-notification layer | `sqlx` |
| Thumbnail cache | Second SQLite file for tiles, sharded files for loupe previews, JPEG tiles | `redb` or `fjall` |
| Directory scan | Our own per OS: `getattrlistbulk`, `FindFirstFileExW`, `getdents64` + `statx`, behind a read-only trait | `std::fs::read_dir` |
| Concurrency | Threads with a per-volume priority scheduler, `rayon` 1.12.0 for CPU work, `crossbeam-channel` to the UI, `tokio` only for HTTP | — |
| ML runtime | `ort` 2.0.0-rc.15 (ONNX Runtime), same weights on every OS | `tract` 0.23.11 |
| ML models | SAM 2.1 Small (AI select), BiRefNet_lite (subject), YuNet + MediaPipe (faces) | See report 07 |
| Updates | Sparkle 2 through `objc2` (same feed and key as today), WinSparkle, Linux package channel | Velopack |
| Installers | Signed `.app`, per-user NSIS, AppImage + `.deb`/`.rpm` | MSIX, Flatpak |
| Foundation | `reqwest` + `rustls`, `serde_json`, `thiserror`/`anyhow`, `tracing`, `fluent-bundle` + `icu`, `jiff`, `keyring`, `blake3`, `clap` | See report 09 |

## Where the reports disagree

- **wgpu version.** Report 02 says pin 30.x because most UI crates sit on it.
  Report 01 found that GPUI's Linux renderer needs `^31.0.1`, and report 03
  targets 31.x. The UI choice decides: 31.x with GPUI, 30.x only if the Slint
  fallback is taken. Either way the whole app uses one wgpu version, and the
  app, not the UI toolkit, creates the device.
- **HEVC.** Report 03 recommends shipping FFmpeg, and any FFmpeg build that
  plays HEVC carries a software HEVC decoder with patent-pool exposure. Reports
  04 and 08 recommend OS decoders for exactly that reason. Open decision, below.
- **Apple-only engines.** Report 04 accepts Apple's RAW engine on Apple
  platforms at launch. Report 07 rejects the same hybrid for masks, because a
  project would then look different per platform. The same argument applies to
  RAW rendering. Open decision, below.

## Findings that change the plan

- **GPUI cannot yet host our surface off macOS.** Its native-view embedding is
  macOS-only; Windows is an unreviewed community pull request and Linux has
  nothing. Expect to carry a small fork, or take Slint.
- **The `trash` crate breaks invariant 1.** On Windows it permanently deletes
  files on network shares; on Linux it copies a NAS file to the home trash and
  deletes the original. Trash needs our own gate per OS.
- **Look Match cannot be ported as is.** Its input is Apple's FeaturePrint,
  which exists nowhere else. The model must be retrained on a portable feature
  extractor.
- **No sky-segmentation model has a licence that allows shipping.** We would
  train our own.
- **RAW colour is the long pole.** Matching Capture One and Lightroom without
  Apple's engine is years of work; report 04 proposes fitting a per-camera look
  to each camera's embedded JPEG.
- **Nikon high-efficiency NEF is patented.** One open-source decoder project
  declined to ship it.
- **Windows code signing.** Microsoft's Artifact Signing accepts individuals
  only in the US and Canada; elsewhere it needs a registered business or an OV
  certificate.

## Decisions for the owner

**Decided on 2026-12-12** (`docs/RUST-REWRITE-PLAN.md`, section 1):
1. **UI:** egui in the direct layout, with GPUI as the fallback. Slint is
   dropped. This is subject to the milestone 0 gate.
2. **HEVC:** OS decoders first, then an LGPL FFmpeg build.
3. **RAW:** one pipeline everywhere.
4. **Swift-era libraries:** upgraded in place.
5. **Mobile:** not now.

The original questions, as the research left them:

1. **UI:** GPUI with a fork for Windows and Linux surfaces, or Slint (its
   royalty-free licence has conditions; read report 01).
2. **HEVC:** ship FFmpeg with HEVC and settle the patent question with counsel,
   or use OS decoders for HEVC and lose some formats on Windows.
3. **RAW rendering:** Apple's engine on Apple platforms at launch (faster to
   ship, edits differ per platform), or one pipeline everywhere from the start.
4. **Existing libraries:** should the Rust app open and upgrade a Swift-era
   library, and update in place over the Swift app through the same Sparkle
   feed? Reports 05 and 08 assume yes.
5. **Mobile:** in scope or not. It rules out little in this stack, but GPUI has
   no mobile story.

## First spikes

The spikes that settle the most, in order:

1. A wgpu grid of 300k tiles inside a GPUI window on macOS and on Windows, at
   display refresh rate (report 01).
2. A hardware-decoded 4K 10-bit HEVC frame imported into wgpu without a CPU
   copy on each OS (report 03).
3. One local-contrast operator on a 100 MP image inside 16.7 ms using the
   proxy-plus-guided-upsample design (report 02).
4. The scan benchmark ported to Rust against the real NAS, compared with the
   Swift numbers in `PLAN.md` (report 06).
5. LibRaw plus our colour pipeline against Apple's engine on a set of reference
   files (report 04).

## Spike results so far (Mac only)

The plan built on these results is in `docs/RUST-REWRITE-PLAN.md`.

Windows and Linux are tested later, by beta testers.

- **Surface hosting** (`spikes/surface-host`): our 16-bit float surface runs
  under GPUI or Slint chrome at the display's refresh rate on macOS. Two
  questions are open: the toolkits' own chrome runs at 60 fps on a 120 Hz
  panel, and the HDR headroom has not been confirmed on screen.
- **Scan** (`spikes/scanbench`): on the NAS (NFS, 8,072 files) a Rust listing
  pass takes 0.03–0.45 s, against 26.6 s for the Swift walker. Four attributes
  (Finder info, access rights, total size, resource fork length) cost 250–315
  times the baseline on NFS, and an ingest must never request them on a
  network volume.
- **Grid** (`spikes/grid`): 300,000 items at 120 fps with about 0.05 ms of
  main-thread work per frame:
  - No placeholders at 30 screens/s.
  - The screen is full 17 ms after a random jump (median).
  - Relayout and re-delivery take under 1 ms, and the place never moves.
  - Loader threads must upload their own thumbnails.
  - Slot-size changes still cost one late frame.
- **Edit engine** (`spikes/edit`): it drags local contrast on a 100 MP debug
  target at 120 Hz.
  - **Halos:** a guided-filter base on a 728×546 proxy halos by 0.03 stops at
    a hard edge; a plain blur of the same radius halos by 2.4.
  - **Accuracy:** the proxy base is within 0.003 stops (p99) of one computed
    at 64× the size, but only when its moments come from full resolution.
    Moments from a mip went 8 stops wrong.
  - **Pointwise sliders** (clarity, compression, exposure and the like) cost
    only the 0.2–0.4 ms view pass: no late frames, 2–3 ms latency.
  - **Radius** costs 0.7 ms.
  - **White balance** needs a full 100 MP read (about 5 ms). Proposal: take
    the moments from mip level 1 while dragging and refine on release.
  - **Export:** a full-resolution apply is 4 ms of GPU.
  - **Memory:** 1.45 GB (Swift: 5.3–6.2 GB).
  - **Open:** local Laplacian, render-pass timestamps on Metal, and real
    photographs for the eps default.
- **Video** (`spikes/video`): VideoToolbox frames reach wgpu 31 with no CPU
  copy, through public API (`texture_from_raw`).
  - **Speed:** importing a frame costs 0.02–0.04 ms, against 3–5 ms for a CPU
    copy. Synthetic 4K60 10-bit HEVC 4:2:0, HEVC 4:2:2 and ProRes 422 HQ decode
    at 110–270 fps and play at 60 fps with 1 dropped frame in 1,201.
  - **Colour:** exact to 1 LSB on the bars.
  - **Memory:** 180 MB, against 1 GB for software decode.
  - **Open:** a real PQ test clip, real camera footage, seeking, and an LGPL
    FFmpeg build.
- **RAW** (`spikes/raw`): LibRaw 0.22.3 against Apple's engine, both reduced to
  decode, demosaic and colour, on the 7 reachable RAW files of the Swift debug
  library. The run was read-only and sandboxed, numbers only.
  - **Colour:** LibRaw with the camera matrix matches Apple within ΔE 1
    (median) on a Sony ARW and one Panasonic S9 RW2.
  - **Where it differs:** the other files differ by ΔE 2.6–7.9. The causes are
    highlight clipping, DNG camera profiles that LibRaw ignores (Ricoh DNG,
    warm bias) and tone on monochrome DNGs.
  - **Speed:** LibRaw takes 0.44–0.71 s for a full render, Apple 0.51–1.43 s.
    Speed is no reason to keep Apple's engine.
  - **Open:** a larger set (the 749 files on the card), our own look, detail at
    100%, and lens corrections.
- **Toolkit comparison** (`spikes/surface-host`, second round): GPUI, Slint
  and egui hosting the same chrome over the same float surface.
  - **Idle:** free in all three.
  - **Cost per frame:** GPUI and egui spend 0.3 ms per frame on light chrome
    and 0.7–1.1 ms on a worst-case animated inspector. Slint spends 1.9–3.0 ms
    on the inspector.
  - **120 Hz:** only egui drove the 120 Hz panel; GPUI and Slint pace
    themselves to 60.
  - **Startup:** GPUI is the leanest (77 MB, window after 0.17 s).
  - **Surface:** it held 115–120 fps under every host.
  - **Hosting:** egui can skip platform hosting entirely, with one swapchain
    that we own. That changed the recommendation from Slint to egui, with
    GPUI as the fallback. Mac feel and frame pacing are gated in milestone 0.
