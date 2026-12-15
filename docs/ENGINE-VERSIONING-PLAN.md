# Engine versioning — plan

> **Status:** proposed 2026-12-15. **Decided by the user 2026-12-15: every platform behaves the same — identical results on macOS, Windows and Linux.** The rest is not yet decided. Nothing here is built. Owner: the develop session (`crates/develop`, `crates/raw`); team-sync and XMP parts need `mirume-48` (see "Who touches what").

## Why

An edit is a promise: the user sets the sliders once and expects the picture to look the same next year. Today nothing keeps that promise. A review on 2026-12-15 found:

- **Every image test is relative.** GPU vs CPU, tiled vs untiled, incremental vs full. A change that moves both paths the same way passes. There are no stored reference images and no real RAW files in the tests; the Swift comparison (`bw_swift_parity.rs`) only runs with `MIRUME_BW_MEASURE_DIR` set.
- **LibRaw floats, and differs per platform.** macOS links whatever Homebrew has (0.22.3 today), Linux release builds use Ubuntu's `libraw-dev`, Windows release builds have no LibRaw at all. CI never builds `--features libraw`, and `scripts/rust/bundle-mac.sh:39` silently builds without it if `pkg-config` can't find it.
- **LibRaw supplies more than pixels.** For non-DNG files the shim (`crates/raw/src/libraw_shim.cpp`, `crates/raw/src/worker.rs:780`) takes black/white levels, the usable sensor area (margins and size), as-shot WB multipliers, and the colour matrices from LibRaw's built-in per-camera table. A LibRaw update can change a camera's colour, or its usable area — which moves every saved crop, mask and brush stroke.
- **GPU tests can pass without running.** With no adapter they print and `return` (17 places in `crates/develop/tests`).
- **Toolchain, runner and pixel-affecting crates float.** `dtolnay/rust-toolchain@stable`, `macos-latest`, no `rust-toolchain.toml`. `wgpu`/`naga`, `moxcms`, `image`, `fast_image_resize`, `half`, `kamadak-exif` all move together on `cargo update`. Rust's `powf`/`exp`/`ln` call the platform maths library.
- **`ProcessVersion` exists but is not a contract.** Only `V1`, shaders never branch on it, nothing ties V1 to fixed output, and an unknown version (`"v2"`) renders silently as V1 (`crates/develop/src/recipe.rs:83`).

Lightroom (Process Version) and Capture One (processing engine) solve this the same way: each edit records the engine it was made with, keeps rendering with that engine's maths, and moves to a newer one only when the user chooses to. This plan does that for Mirume.

## The promise

> **An edited picture renders the same in every future Mirume, on every platform, until the user upgrades it.**

"The same" means two things, because only one of them is technically possible to make bit-exact:

- **Canonical render — bit-identical everywhere.** Everything Mirume saves or hands on — exports, edits published to Immich, stored previews of edits — comes from the CPU render, which is made bit-identical on macOS, Windows and Linux, Apple Silicon and x86-64 (see "Identical on every platform").
- **On-screen preview — visually identical.** The live GPU preview is held to ≤ 1/255 of the canonical render (at most one step of an 8-bit value). Bit-exact GPU output across Apple, NVIDIA, AMD and Intel GPUs and Metal / DirectX 12 / Vulkan is not achievable: shader compilers and drivers may differ in division, `pow`/`exp`/`log` and fused multiply-add. The screen differs anyway — monitors and colour management are not ours.

Unedited pictures carry no promise across engine versions — they always use the newest engine — but across platforms they render identically too.

## What an engine version is

**Engine N = the rendering maths + the data it reads, frozen together.** It is not "a LibRaw version". Shipping old LibRaw builds side by side forever is not workable, and not needed: what changes a picture's look is the per-camera data, and that we can own.

| Part of Engine N | Why it's in |
|---|---|
| Develop pipeline maths: CPU reference (`crates/develop/src/cpu.rs`, `pointwise.rs`, `spatial.rs`, …) and the WGSL shaders | It *is* the look |
| RAW pipeline after unpacking: demosaic, WB, highlight reconstruction, camera→working-space colour (`crates/raw`) | Same |
| **Camera table vN** (see below): colour matrices, black/white levels, usable area, per camera | The part LibRaw would otherwise change under us |
| **Tool defaults** as they apply to a recipe | Canonical JSON omits default values, so changing a default silently changes every old recipe that relied on it |
| Bundled data that renders: the 20 `spektrafilm` LUTs, built-in B&W presets, `LookMatch2Bv3.bin` weights | Swapping a file changes the output |

| Not part of the engine | How it stays safe instead |
|---|---|
| LibRaw's **unpack** of raw pixel values | It's a lossless decode; a change there is a bug fix everyone gets. Reference test layer A flags it. |
| Output stage of exports: ICC conversion (`moxcms`), resizing (`fast_image_resize`), encoders (`image`, ImageIO) | Every export is a new file; held to tolerance by reference tests, not versioned |
| Thumbnails and embedded previews of **unedited** files | No edit, no promise |
| UI | — |

The version number is the engine's own (`Engine 1`, `Engine 2`), independent of the app version. Engines ship rarely — about once a year, collecting the visible changes since the last one.

## Identical on every platform

Decided 2026-12-15. As of today the platforms differ in almost every input to a render:

| # | What differs today | Where | Fix |
|---|---|---|---|
| 1 | **RAW decoding.** macOS: Homebrew LibRaw. Linux release: Ubuntu's LibRaw package. Windows release: no LibRaw — camera RAWs and compressed DNGs fall back to the camera's embedded JPEG, and edits apply to that 8-bit preview. | `release.yml`, `bundle-mac.sh`, `crates/raw/src/worker.rs:124` | One LibRaw, built from a pinned source tag on all three platforms (see "Camera table"). Building without it becomes impossible for a release. |
| 2 | **JPEG decoding.** libjpeg-turbo where `pkg-config` finds it (macOS, Linux), the `image` crate's decoder otherwise (Windows). Different decoders round differently. | `crates/media/src/decode.rs:88`, the `turbojpeg` feature | One decoder everywhere: libjpeg-turbo built from a pinned source, same settings. Verify its SIMD and plain-C paths agree, or force one. |
| 3 | **HEIC decoding and export.** ImageIO on macOS; something else elsewhere. | `crates/media/src/mac.rs`, `crates/develop/src/export_plan.rs` | One pinned HEIF decoder/encoder everywhere (e.g. libheif + libde265 for decoding — HEVC decoding itself is bit-exact by standard). Do the YCbCr → RGB conversion and chroma upsampling in our own code, so it is the same everywhere. ImageIO stays only for things that don't touch pixels. |
| 4 | **AI masks** (Subject, People, Select, Face). Apple Vision on macOS; a mock on Windows/Linux. A masked edit looks entirely different. | `crates/ml`, `crates/develop/src/masks.rs:99` | **Compute once, store with the edit.** The mask the user saw when making the edit is saved (library DB, and synced through the team folder) and reused everywhere. Re-running a model is only done when the user asks. This also keeps masked edits stable when Apple updates Vision — part of the engine promise. |
| 5 | **Maths library.** The CPU code calls `powf`/`exp`/`ln`/`log2`/`cbrt`/`atan2`/`sin`/`cos` about 166 times in `crates/develop` and `crates/raw`; Rust forwards these to the platform's maths library, which differs between macOS, glibc and MSVC in the last bits. | `crates/develop/src`, `crates/raw/src` | Use one pure-Rust implementation everywhere (the `libm` crate, or our own for hot paths). A lint or test keeps new calls from slipping back to `std`. Basic `+ − × ÷ √` are exact IEEE on every CPU and need nothing. |
| 6 | **Crates that pick CPU-specific code paths** (NEON on Apple Silicon, AVX2 on x86). `fast_image_resize` (export scaling), `moxcms` (ICC conversion) — not yet verified whether their paths round differently. | `crates/develop` export | Test each across Apple Silicon and x86-64 with the reference suite; where they differ, force the portable path or replace the step with our own code. |
| 7 | **Video export** goes through VideoToolbox on macOS. Hardware video encoders are not deterministic, on any platform. | `crates/video` | The promise covers the **graded frames** (identical before encoding), not the encoded video bytes. |
| 8 | **RAW worker sandbox** exists only on macOS (`sandbox-exec`). Not a pixel difference, but "behaves the same" should include safety once LibRaw ships everywhere. | `crates/raw/src/worker.rs:387` | Windows: AppContainer / restricted token. Linux: seccomp + landlock (or bubblewrap in the Flatpak). |

Things that are already the same everywhere and must stay so: IEEE `f32` arithmetic (Rust never fuses or reorders it on its own), `f16` conversions (`half` rounds to nearest-even on every CPU), the develop CPU code is single-threaded per tile (no `rayon`, so no order-dependent sums). Any future parallel reduction must use a fixed split, never work-stealing order.

**What "identical" is measured on:** decoded pixel values of the output. Encoded bytes of lossless formats (TIFF, PNG) are then identical too, apart from metadata like timestamps; lossy JPEG is byte-identical because the same pinned encoder runs with the same settings.

**Enforcement:** the CPU reference suite (layers A and B below) runs on **macOS, Windows and Linux in CI**, against the same committed reference hashes. Today Windows and Linux only compile the tests (`cargo test --no-run`); that changes. A platform difference then fails CI the day it appears. Windows on ARM and Linux on ARM join when they become release targets.

## Camera table

A file shipped with the app (read-only app data — no new bytes written anywhere, invariant 1 is untouched), keyed by normalised make/model:

- colour matrices (`cam_xyz` / `rgb_cam` as used today), and the dual-illuminant data where we have it
- black level and per-channel `cblack`, white level
- usable area: margins, width, height
- the LibRaw version the entry was captured from (diagnostics only)

Rules:

1. **Generated, never hand-typed.** A `mirume-cli` subcommand dumps the values LibRaw gives for each camera at the pinned version. Input: the reference RAWs plus LibRaw's own camera list.
2. **Append-only within a version.** A newer LibRaw may *add* cameras to table v1; it may never change an existing entry. Changing an entry means table v2, which belongs to Engine 2.
3. **Lookup:** table vN for the recipe's engine → if the camera is missing (a camera newer than the table), use LibRaw's live values; the next app release appends it.
4. **DNGs carry their own matrices and levels** in the file; they don't need the table, only for the fields a DNG leaves out.
5. **Record the source size in the recipe** (new optional field, e.g. `sourceSize`), so a size mismatch is detected and shown instead of crops and masks landing in the wrong place. This touches the Swift-compatible recipe schema — propose to `mirume-48` first.

**Pin LibRaw itself:** build it from source at a pinned tag on all three platforms (`cc` in `crates/raw/build.rs`) instead of Homebrew or distro packages. A test asserts `libraw_version() == EXPECTED`. Bundling and release fail if LibRaw is missing. CI builds and tests `--features libraw`.

## What the user sees

No prompt when clicking a picture. A prompt on every click gets dismissed unread and interrupts culling.

- **Edited pictures** stay on their engine and look exactly as before. The Inspector shows a small *Engine 1* badge.
- **Upgrade** (button on the badge): shows before/after, then upgrades. It is one step in the edit history, so ⌘Z takes it back.
- **Upgrade selection to Engine N** (menu command): batch upgrade, with a preview of a few pictures first.
- **Unedited pictures and new edits** always use the newest engine.
- **A tool that only exists in a newer engine** shows disabled on an older-engine picture, with "Upgrade to use this".
- **Paste adjustments / apply a style / Match a look:** the pasted settings carry their engine. On an unedited target they bring that engine along. On an edited older-engine target, the paste offers "Upgrade and paste" — a question at that moment is fine, because the user just started an action that needs it. `.mirumestyle` files record their engine.
- **Unknown newer engine** (a recipe saved by a newer Mirume, e.g. a teammate's): the picture shows its unedited render with "Edited with a newer Mirume — update to see this edit". The recipe is kept byte-for-byte; editing it is disabled. Never render it with an older engine.

All strings in English and German, as usual.

## Team sync

Team sync merges recipes field by field and currently strips `processVersion` before merging (`crates/db/src/team.rs:103`, `is_recipe_meta_key`). Once a second engine exists, that would mix Engine 1 and Engine 2 fields in one recipe.

Proposal: the engine version travels with every recipe change. When an incoming change has a different engine than the local recipe, take the incoming recipe whole (the newer HLC wins) instead of merging fields. A teammate on an older app sees the "newer Mirume" state above. Needs `docs/TEAM-SYNC.md` and the team owner's agreement.

## XMP sidecars

The opt-in sidecar writes Lightroom `crs:` fields plus `mirume:crsHash` (`crates/media/src/xmp.rs`). `crs:ProcessVersion` there is Lightroom's own number for those translated fields and stays as it is. If the sidecar ever carries the Mirume recipe itself, it gets a `mirume:engine` attribute alongside.

## Code shape

- **`EngineVersion`** grows out of `ProcessVersion` in `crates/develop/src/recipe.rs`. The JSON key stays `"processVersion"` with values `"v1"`, `"v2"`, … for wire compatibility with existing recipes and the Swift schema. Unknown values become `EngineVersion::Unknown(String)`, never `CURRENT`.
- **Branch only what changed.** `match version { V1 => tone_v1(..), V2 => tone_v2(..) }` per stage in Rust; in WGSL, a pipeline override constant per version (pipelines cached per version), so there's no per-pixel branch. The version already reaches the shaders in `DevelopUniforms.wb[3]`.
- **Old engines' code is never deleted.** That is the price of the promise, and why engines ship rarely.
- **`defaults_for(version)`** replaces bare defaults wherever a missing recipe field is filled in.
- **`upgrade(recipe, from, to)`** translates slider values when a slider's meaning changes, approximating the old look (Lightroom does the same). Covered by tests that compare old-engine and upgraded renders.
- **Caches:** anything persisted that holds a rendered edit is keyed by engine version + camera table version. `EditedThumbStore` is in memory and keyed by file id; it just needs a refresh after an upgrade.

## Proving it: reference test suite

Runs in `cargo test`, three layers, so a failure points at its cause:

| Layer | Stored | Compared | Catches |
|---|---|---|---|
| **A. Unpack** | Hash of the unpacked raw data + JSON of size, margins, levels, WB multipliers, matrices, orientation | Exact | LibRaw changes |
| **B. CPU render** | Hash of the float output per (image × recipe × engine), plus the output itself for diff reports | **Exact, on every platform** — one set of references for all three | Code, maths-library, decoder and platform differences |
| **C. GPU render** | Compared against B | Max abs ≤ 1/255 and mean ΔE2000 under a limit (to set from measurements), on every GPU we can test | `wgpu`/`naga`/driver changes |

Layers A and B run on all three platforms in CI (they need no GPU). Layer C runs wherever a GPU is present: locally, before releases, and on beta testers' machines through `mirume-cli`.

- **Images:** about 8–10 RAWs the user owns — one each for Sony, Canon, Nikon, Panasonic RW2, Fuji X-Trans, a monochrome DNG, a linear DNG, a float DNG — plus a JPEG and a TIFF. **Never NAS data** (confidentiality rules in `docs/RUST-REWRITE-HANDOVER.md`). Storage is an open question below.
- **Recipes:** no edit; each of the 28 tools alone at a non-default value; a few combined looks; the 12 B&W presets; a LUT stack; layers and masks.
- **References are frozen per engine.** Engine 1's references never change. Engine 2 gets its own set.
- **Blessing:** `MIRUME_BLESS=1` regenerates and writes a report (numbers plus difference heatmaps). New references are a deliberate commit, never a side effect.
- **GPU required:** `MIRUME_REQUIRE_GPU=1` turns the skip into a failure. Set it locally and in `scripts/release-mac.sh` before a release, since CI runners may have no usable GPU.
- **In-version change rule:** a change that stays inside the tolerance may ship in the current engine. Anything beyond waits for the next engine.

## Runbooks

**Updating LibRaw**
1. Bump the pinned tag; build on all three platforms.
2. Run layer A. Unpack hashes should not move; if one does, decide per camera whether it's a fix.
3. Diff the camera table: new cameras are appended; changed entries are reported and **not** applied to table v1.
4. Optional: a summary-only `mirume-cli` pass over the real library — counts per camera of changed entries, nothing else.
5. Layers B and C must pass unchanged.

**Updating Rust crates or the toolchain**
1. One grouped PR (`cargo update` or a `rust-toolchain.toml` bump).
2. Layers B and C must pass. If they don't: find the crate, pin it back, or — if the change is wanted — hold it for the next engine.

**Shipping Engine N+1**
1. Collect the held changes behind `V(N+1)` branches.
2. Write `upgrade(N → N+1)` and its tests.
3. Generate references for N+1. Engine N's references stay untouched and keep passing.
4. Flip `CURRENT`. Release notes say what changed and that existing edits are untouched until upgraded.

## Phases

| Phase | Content | Needs a second engine? |
|---|---|---|
| **P0 — Safety gates** | CI builds and tests `--features libraw`; bundling and release fail without LibRaw; `MIRUME_REQUIRE_GPU`; `rust-toolchain.toml` and a fixed runner image; **Windows and Linux CI run the tests instead of only compiling them** | No — small, do first |
| **P1 — Same decoders everywhere** | Pinned LibRaw, libjpeg-turbo and HEIF decoder built from source on all three platforms; Windows gets real RAW decoding | No |
| **P2 — Same maths everywhere** | `libm` instead of platform maths; check `fast_image_resize` / `moxcms` across CPUs; AI masks computed once and stored with the edit | No |
| **P3 — Declare Engine 1** | Reference suite layers A–C, one set of references for all platforms; freeze Engine 1; camera table v1 generator and lookup; `sourceSize` in recipes | No |
| **P4 — Safe with mixed versions** | `EngineVersion::Unknown` → read-only "newer Mirume" state; team sync carries the engine; `defaults_for(version)` | No — protects users before Engine 2 exists |
| **P5 — Upgrade UI** | Badge, Upgrade with before/after, batch upgrade, disabled new tools, paste/style handling | Only when Engine 2 is near |
| **P6 — Engine 2** | When there is a visible change worth shipping | — |

P1 and P2 come before declaring Engine 1 on purpose: Engine 1's references should be made once, after the platforms agree, not frozen and then broken.

## Decided

- **2026-12-15 — identical results on every platform.** Windows and Linux get the same pinned LibRaw (and the same JPEG/HEIF decoders) as macOS. The canonical CPU render is bit-identical across platforms; the GPU preview is held to ≤ 1/255 of it.

## Open questions for the user

1. **Name in the UI:** "Engine 1" (Capture One-style) or "Process version 1" (Lightroom-style)?
2. **Exports from the CPU render:** bit-identical exports mean exporting through the CPU path, which is slower than the GPU. Accept that, after measuring it at 24, 61 and 100 MP? (Alternative: GPU exports that are only visually identical across platforms.)
3. **AI masks stored with the edit:** agreed? It adds stored mask data per masked edit (library DB and team folder), and a masked edit stays fixed even when a better model arrives, until the user recomputes it.
4. **Reference RAWs:** commit to the repo, Git LFS, or a private download pinned by SHA-256?
5. **Unedited pictures** follow the newest engine (proposed). Agreed? Culling decisions made on the old look would see the new one.
6. **Cadence:** about one engine a year (proposed)?

## Who touches what

| Area | Crate / file | Owner per `CLAUDE.md` |
|---|---|---|
| `EngineVersion`, branches, defaults, upgrade, references | `crates/develop` | develop session |
| Camera table, pinned LibRaw, layer A | `crates/raw`, `crates/cli` | develop session |
| Pinned JPEG/HEIF decoders, own YCbCr conversion | `crates/media` | `mirume-48` |
| Stored AI masks | `crates/ml`, `crates/develop/src/masks.rs`, `crates/db` | `mirume-48` (DB schema: `mirume-d1`) |
| `libm` instead of platform maths | `crates/develop`, `crates/raw` | develop session |
| `sourceSize` in the recipe schema | `crates/develop` (Swift wire format) | propose to `mirume-48` |
| Team merge with engine version | `crates/db/src/team.rs`, `docs/TEAM-SYNC.md` | `mirume-48` |
| `mirume:engine` in sidecars | `crates/media/src/xmp.rs` | `mirume-48` |
| Badge, Upgrade, batch command, strings | `crates/ui`, `crates/session` | `mirume-48` |
| CI, bundling, release gates | `.github/workflows`, `scripts/` | `mirume-48` (see `docs/RELEASING.md`) |
