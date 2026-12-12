# Rust rewrite: handover (2026-12-12)

This is where the Rust rewrite stands and how to pick it up. The research and
six spikes and a toolkit comparison are done; no product code exists yet. The video and RAW spikes were
added later the same day; the video spike was started by another agent and
finished in this session.

**The plan is [`docs/RUST-REWRITE-PLAN.md`](RUST-REWRITE-PLAN.md)**: decisions re-evaluated after the
toolkit comparison, the architecture, design rules and milestones M0–M5.

The detail lives in:
- [`docs/rust-research/README.md`](rust-research/README.md): the recommended stack, the owner decisions and a summary of every spike.
- The nine area reports next to it.
- Each spike's `README.md`.

## Where things are

- **Branch:** `rust-rewrite`, checked out as its own worktree at
  `/Users/marco/Projects/mirume-rust`. The main checkout at
  `/Users/marco/Projects/mirume` stays on `main`, because other sessions share
  it. Work on the rewrite only in this worktree.
- **Committed on 2026-12-12** (research, spikes, plan and this handover).
  Commit further work when the user asks, using the CLAUDE.md form
  `git add <paths> && git commit -m "…" -- <paths>`.
- **Build output and results** all live under `build/`, which is git-ignored:
  - `build/spike-target`: the shared Cargo target. Each spike's `.cargo/config.toml` points there.
  - `build/spike-results/<spike>`: result files and screenshots.
  - `build/grid-library`: the 15 GB synthetic library.

  All three are on the `SAFE-TO-DELETE.txt` list. Every number that matters is
  copied into the READMEs, so losing them costs only a rerun.
- **Cargo is not on PATH:** run `export PATH="$HOME/.cargo/bin:$PATH"` first.

## Rules that apply to this work

These come from the user, and the CLAUDE.md invariants apply unchanged.

- **The NAS is confidential and irreplaceable.** The pictures on it are client work.
  - Never open, decode, view, screenshot or upload any image or video from the NAS or from a library source folder.
  - Never print or pass on its file or folder names.
  - Do not hand any of it to subagents or external services.
  - Anything run against the NAS must be read-only by construction **and** run under `sandbox-exec -p '(version 1)(allow default)(deny file-write*)'`; `spikes/scanbench/run-readonly.sh` does this.
  - Print counts and timings only.
  - Touch only a path the user names.
- **Synthetic or debug images only** for spikes. The grid, edit and video spikes generate their own.
  - **One exception.** On 2026-12-12 the user approved the RAW files of the Swift debug build's library for the RAW spike. The NAS rules above were applied to them unchanged:
    - read-only and sandboxed;
    - pictures in memory only, over a pipe;
    - numbers only, never names or images.
  - Some of those files are on the NAS. The path list exists only in the session scratchpad.
- **Screenshots:** capture only our own test window, with `screencapture -x -o -l <window_number>`; the hosts print their window number. Never capture a whole display.
- **Testing is Mac-only for now.** Windows and Linux are built for, but they will be tested only once beta testers arrive. Do not plan work that waits on them and do not ask for a machine; label results as Mac-only evidence.
- **Mobile is out of scope for now**, but keep it possible: do not pick things that rule it out without saying so.
- **Shared formats stay platform-neutral.** This covers the team journal, sidecars and exports: JSON, `/` paths in NFC, specified hashes, versioned formats. No bookmarks or plists.
- **Agents do not delete files.** Put leftovers on the list with `python3 scripts/leftovers.py add --reason "…" <path>`. It accepts only `build/`, `.build` and `/tmp` paths. `rm -rf` is refused by permissions anyway.

## What was decided, and what is still the owner's call

- **Settled by measurement:**
  - The grid, the viewer and the edit canvas are our own wgpu renderers in crates that do not depend on the UI toolkit.
  - The display surface is `Rgba16Float` with `ExtendedSrgbLinear`. 8-bit is a no-go for a professional tool; the user said so.
  - wgpu is 31.0.1.
- **Decided by the owner on 2026-12-12: yes to every recommendation.** The
  reasons are in the plan, section 1.
  1. **UI toolkit:** the recommendation is now **egui, direct layout**, with
     GPUI as the fallback and Slint dropped. The reasons:
     - egui is as fast as GPUI and can drive 120 Hz;
     - it needs no platform-specific hosting;
     - its licence is the simplest.

     The milestone 0 gate still checks Mac feel and frame pacing. If the
     gate fails, GPUI takes over.
  2. **HEVC:** OS decoders first, then an LGPL FFmpeg build.
  3. **RAW:** one pipeline everywhere.
  4. **Swift-era libraries:** upgrade them in place.
  5. **Mobile:** not now, answered by the user.

## Spikes done (M2 Max, macOS 27.2)

| Spike | Question | Answer | Open |
|---|---|---|---|
| `spikes/surface-host` | Can our float surface sit under GPUI or Slint chrome? | Yes, at 120 fps under both. GPUI uses a public API (`NativeView`); Slint needs a layer-order workaround. | The toolkits' chrome ran at 60 fps on the 120 Hz panel, but a plain AppKit test did too, so the cause is unknown. EDR headroom read 1.0 throughout, so HDR on glass is unconfirmed. Retest both with the external Dell unplugged. |
| `spikes/scanbench` | Rust listing speed on the NAS | 0.03–0.45 s against 26.6 s in Swift, for 8,072 files over NFS | Finder info, access rights, total size and resource fork length cost 250–315× on NFS. Never request them on a network volume. |
| `spikes/grid` | 300,000 thumbnails in wgpu | 120 fps; main-thread work ≤0.08 ms per frame (p99); no placeholders at 30 screens/s; full 17 ms after a jump (median) | Slot-size change hitch of 17–26 ms; text; running inside a toolkit; a cold-disk number |
| `spikes/edit` | Local contrast on 100 MP inside one frame | Guided base on a 728×546 proxy with full-resolution moments: halo 0.03 stops (blur: 2.4), p99 error 0.003 stops. Pointwise sliders cost 0.2–0.4 ms; radius 0.7 ms; white balance about 6 ms. Export apply 4.1 ms GPU. 1.45 GB. | See "Next steps" |
| `spikes/video` | Hardware-decoded 4K 10-bit into wgpu with no CPU copy | Yes, through public wgpu API (`texture_from_raw`): 0.02–0.04 ms per frame against 3–5 ms copied. HEVC 4:2:0 and 4:2:2 and ProRes 422 HQ decode at 110–270 fps, play 4K60 with 1 drop in 1,201, exact to 1 LSB on the bars. 180 MB. | A real PQ clip (the test clip is only tagged PQ); camera footage; seeking; an LGPL FFmpeg build (Homebrew's is GPL) |
| `spikes/surface-host` (round 2) | GPUI vs Slint vs egui under the same chrome, over the same surface | Idle free in all three. Per frame, GPUI and egui spend 0.3 / 0.7–1.1 ms (light / worst case) and Slint 1.9–3.0 ms worst case. Only egui ran its chrome at 120 Hz. GPUI is leanest (77 MB, 0.17 s to window). The surface held 115–120 fps under all. | Frame pacing in the direct layout (photo on a render thread); Mac-feel prototype; wgpu 30 vs 31 |
| `spikes/raw` | LibRaw against Apple's engine | On the debug library's 7 reachable RAWs, LibRaw with the camera matrix is within ΔE 1 (median) of Apple's bare decode on a Sony ARW and one S9 RW2. Other files differ by 2.6–7.9 because of highlight clipping, DNG profiles LibRaw ignores, and tone on mono DNGs. LibRaw takes 0.44–0.71 s, Apple 0.51–1.43 s. | The 749 card files; our own look; detail at 100%; lens corrections; rawler |

Run commands are in each spike's README.

## Lessons that cost time

- **Moments for a proxy guided filter must come from full resolution.** Taking
  them from a mip makes the filter treat fine texture as flat; the zone plate
  went 8 stops wrong. Moments from mip level 1 are acceptable during a drag
  (≤0.33 stops); level 2 is not.
- **The GPU clocks down under light per-frame load.** Timestamps inside an
  interactive run overstate cost by about 1.5–2×. For "what does this pass
  cost", encode n copies in one command buffer and divide the wall time by n
  (`view_throughput` and `base_throughput` in `edit-engine`).
- **Metal render-pass timestamps are broken here.** The end-of-pass timestamp
  resolves to the previous frame's value, even from a later submission.
  Compute-pass timestamps are fine. The edit bench's "view GPU" column reads 0
  for this reason.
- **Upload from the loader threads, not the main thread.** Main-thread
  `write_texture` cost 3–7 ms a frame in the grid; on the loader threads it is
  about 0.05 ms.
- **Keep the anchor until the user scrolls.** A sticky anchor across relayouts
  (Swift's `placeAnchor` rule) took width-drag drift from 164 pt to 0.
- **wgpu 31 API changes:**
  - `TextureDescriptor.texture_binding_view_dimension`
  - `VertexState.buffers` takes `&[Option<…>]`
  - `get_mapped_range()` returns a `Result`
  - `PollType::wait_indefinitely()`
- **wgpu 31 limits:** `max_texture_array_layers` defaults to 256 (request the adapter's limit), and large readbacks need `max_buffer_size` raised.
- **Shaders:**
  - `target` is a reserved word in WGSL.
  - A naga test that validates every shader (`spikes/edit/edit-engine/tests/shaders.rs`) catches such errors before run time.
  - Auto-derived bind-group layouts drop bindings a shader never reads, so the bind group must leave them out too.
- **Building the Swift package in this worktree rewrites `Package.resolved`**
  and drops the Sparkle pin. Restore it with `git checkout -- Package.resolved`.
- **A full Swift scanbench run on the NAS takes over 13 minutes.** Bound it
  with `--no-warmup --repeat 1`.
- **LibRaw's memory manager owns the processed image.** Deleting the `LibRaw`
  instance frees `dcraw_make_mem_image`'s buffer, which caused a segfault. Free
  the image, then the instance. Monochrome DNGs come back with one channel.
  `libraw_r.pc` asks for `-lstdc++`, which macOS lacks, so emit the link lines
  yourself.
- **LibRaw's OpenMP needs one write.** Under the no-write sandbox, libomp
  aborts unless `/private/tmp/__KMP_REGISTERED_LIB_<pid>` may be created. Allow
  exactly that regex.
- **Compare RAW engines with Apple's looks off.** `CIRAWFilter` keeps shadow
  bias, shadow boost, highlight recovery, contrast, detail and noise reduction
  on even with `boostAmount = 0`. Leaving them on doubled the apparent
  difference.
- **Measure toolkits side by side, interleaved, with repeats.** Late-frame
  counts swing from 0 to over 100 between identical runs, so single runs
  mislead. `run-matrix.py` interleaves the hosts. Its third round was cut
  short when the previous session's usage quota ran out; an extra run filled
  the gap (`build/spike-results/toolkit/combined.jsonl`).
- **The 60 fps chrome cap is the toolkits', not macOS's.** egui reached 120 fps
  on the same panel, with the same external monitor attached.
- **A tagged clip is not an encoded clip.** ffmpeg's `-color_trc smpte2084`
  only labels the stream. A real PQ test needs `zscale`.

## Next steps, in order

**Milestone 0 of the plan is next; the toolkit is decided**:
the workspace, CI, the read-only test, the command registry, the direct-layout
shell with a render thread, and the Mac-feel prototype. The items below are
spike follow-ups that fold into milestones 1–4.

1. **RAW follow-ups** (`spikes/raw/README.md`). These settle owner decision 3.
   - Rerun on the debug library's card (749 S9 RW2) once it is mounted.
   - Apply DNG camera profiles (forward matrices, HueSatMap, LookTable) and rerun the Ricoh DNG.
   - Highlight reconstruction with a defined clip point.
   - The monochrome DNG tone.
   - Try rawler.
2. **Video follow-ups** (`spikes/video/README.md`):
   - A PQ/HLG clip that is really encoded (`zscale`).
   - Seeking and scrubbing with a warm decoder session.
   - An LGPL FFmpeg build.
3. **Edit engine follow-ups** (`spikes/edit/README.md`):
   - Moments from mip level 1 while white balance is dragged, then one full-resolution refinement on release.
   - Local Laplacian, the other half of report 02's spike 2.
   - A better downsampling filter for the fit-view mips: the zone plate aliases.
   - eps and radius defaults, which need real photographs. The debug-library approval covers RAW numbers, not viewing, so ask first.
   - Pipeline-compile stutter and CPU/GPU parity (spikes 4 and 5 in report 02).
4. **Grid follow-ups:**
   - Fix the slot-size hitch: keep each size's array and switch with hysteresis.
   - Text: date headers and badges.
   - Host the grid inside the chosen toolkit once the owner picks one.
5. **Surface-host retest** with only the built-in display connected: chrome at 120 Hz and EDR headroom above 1.0.
6. **Then the owner decisions**, above all the UI toolkit, before any product crate is started.

## Leftovers

`SAFE-TO-DELETE.txt` at the worktree root lists 12 paths, about 25.8 GB in all:
- `build/spike-target`
- `build/spike-results` and five superseded quality folders inside it
- `build/grid-library`
- `build/video-clips` (514 MB of synthetic clips)
- three scratchpad items under `/private/tmp`, one of them the RAW path list

Homebrew's `libraw` (0.22.3) was installed for the RAW spike. Remove it with `brew uninstall libraw` if it is no longer wanted.

The user empties it with `scripts/leftovers.py delete`.
