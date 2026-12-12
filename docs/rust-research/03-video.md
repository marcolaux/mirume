# 03 — Video decode, playback, audio and video metadata

Researched 2026-12-12. Versions and dates were read from crates.io, GitHub and project sites on that day unless a line says "from memory, unverified".

## Requirements

What the Swift app does today and the rewrite must keep (`PLAN.md`, `Sources/MirumeMedia/Log/`, `VideoThumbnailer.swift`, `VideoMetadataReader.swift`, `VideoSurface.swift`, `VideoExporter.swift`):

- **Playback** through a per-frame colour hook: log → Rec.709, optional `.cube` LUT, then the edit recipe. Slider changes show on the next frame, also when paused.
- **Controls**: play/pause, J/K/L shuttle (±1×, 2×, 4×, 8×), frame step both ways, 5-second skim, scrub with coalesced seeks, loop, mute and volume that persist.
- **Autoplay with sound once navigation settles**; two clips are never audible at once; 2–3 warm players are recycled.
- **Poster frames and filmstrip stills** from the nearest sync frame, HDR tone-mapped to SDR, through the same colour chain as playback so grid, canvas and viewer agree.
- **Scan-time metadata without a full read**: creation date, duration, frame rate, size, codec fourcc, bit depth, `colr` tags, make and model, vendor strings, the Sony `M01.XML` sidecar, playability.
- **Log detection** in tiers: Apple Log tag, Sony XML, vendor atoms, `colr` mismatch plus 10-bit, then the poster frame's luma flatness. "Not log" is a stored answer.
- **Slow shares**: an honest "network too slow" state and copy-to-local-cache-then-play.
- **Export** of an edited clip as a new file (HEVC or ProRes 422, audio passed through), only on explicit command.
- **Clean**: source files are opened read-only and nothing is written beside them.

## Candidates

| Candidate | Version seen | Frames into wgpu without a CPU copy | Camera formats | Verdict |
|---|---|---|---|---|
| FFmpeg libs via `ffmpeg-next` + `ffmpeg-sys-next` | 9.1.0 / 9.1.1, 2026-11-11; FFmpeg 9.1 "Gauss", 2026-11-20 | Yes, with our own import code per OS | All of them, plus MKV, MXF, DNxHR, 10-bit H.264, ProRes RAW | **Primary** |
| `ffmpeg-the-third` | 6.0.0+ffmpeg-9.0, 2026-08-09 | Same | Same | Drop-in alternative binding |
| `rsmpeg` | 0.18.0+ffmpeg.8.0, 2025-08-24 | Same | Same | Lags two FFmpeg releases |
| GStreamer via `gstreamer-rs` | 0.25.4, 2026-09-21; GStreamer 1.28.4, 2026-06-12 | Possible per OS, more indirection | Broad (gst-libav wraps FFmpeg) | Linux leg of the fallback |
| libmpv via `libmpv2` | 7.0.1, 2026-11-07; mpv 0.42.0, 2026-11-05 | No. Render API targets OpenGL, D3D11 or CPU memory | Broad | Rejected |
| libVLC via `vlc-rs` | 0.3.0, 2018-06-10 | No | Broad | Rejected, binding dead |
| OS stacks via `objc2-*` and `windows` | objc2 0.6.5 (2026-10-05), framework crates 0.3.2 (2025-10-04); `windows` 0.101.0 (2026-11-30) | Yes on macOS; yes on Windows through DXGI | macOS as today; Windows thin | **Fallback** |
| Vulkan Video with wgpu: `gpu-video` (was `vk-video`) | 0.5.0, 2026-11-10 | Yes | H.264 decode only | Too narrow |
| Pure Rust: `rav1d`, `re_mp4`, `mp4-atom`, `symphonia`, `openh264` | 1.1.0 (2025-05-07), 0.6.0 (2026-11-27), 0.17.1 (2026-11-04), 0.6.1 (2026-08-13), 0.9.10 (2026-11-10) | n/a | No HEVC, no ProRes | Parsing only |

**FFmpeg bindings.** `ffmpeg-next` has by far the most use (2.9 M downloads in 90 days against 79 k for `ffmpeg-the-third`) and already tracks FFmpeg 9.1. Gyroflow, the closest existing Rust app (FFmpeg decode, wgpu processing, BRAW and R3D SDKs), pins `ffmpeg-next = "9.1.0"`. Its README says "maintenance-only mode": it follows FFmpeg releases but does not grow new safe API. That is acceptable, because the parts that matter here — hardware device contexts on our own GPU device, `AVD3D12VAFrame`, `AVVkFrame`, `AVDRMFrameDescriptor`, a custom `AVIOContext` — are raw FFI in every binding. Plan for `ffmpeg-sys-next` plus a small safe layer of our own. `ffmpeg-the-third` is actively developed, supports FFmpeg 5.1–9.0, and is a cheap switch. `rsmpeg`'s newest release targets FFmpeg 8.0.

**GStreamer.** The Rust bindings are first-class and it brings a whole player (`playbin3`, clocking, audio sinks). Against it: a large plugin runtime to ship on macOS and Windows, pipeline preroll on every clip change, and platform memory types that still need the same wgpu import work. Camera formats go through `gst-libav`, which is FFmpeg with a layer on top.

**libmpv.** The best ready-made player. The render API in 0.42.0 offers OpenGL, a Direct3D 11 backend new in that release (`render_d3d11.h`) and a slow software path; there is no Vulkan, Metal or wgpu target. mpv renders finished RGB into a target it is given, so our colour chain would sit behind mpv's renderer rather than replace it, OpenGL would be the only route on macOS, and posters would need a second path.

**libVLC.** Same shape as libmpv. `vlc-rs` on crates.io has not been released since 2018.

**OS stacks from Rust.** AVFoundation and VideoToolbox through the `objc2` framework crates reproduce today's behaviour and coverage on macOS exactly. Media Foundation through `windows` gives DXVA-decoded DXGI surfaces, but has no ProRes or DNxHR and its HEVC decoder needs the Store's HEVC Video Extensions (from memory, unverified). Linux has no OS stack; the distro's GStreamer is the nearest thing. That makes three engines with three seek behaviours.

**Vulkan Video through wgpu.** wgpu 31.0.1 (2026-12-05) has no video decode API; its changelog mentions none. `gpu-video` 0.5.0 decodes into `wgpu::Texture` NV12 planes, but its support table lists H.264 decode only, with H.265 and AV1 decode "planned". FFmpeg's Vulkan hwaccel is the practical way to reach Vulkan Video.

**Pure Rust.** No pure-Rust HEVC or ProRes decoder exists (from memory; none found). `rav1d` has had no release since May 2025; the C `dav1d` is what FFmpeg links. `symphonia` could decode audio, but FFmpeg is already demuxing the file. The MP4 parsers are useful for the scan (below); `mp4parse` 0.17.0 dates from 2023.

## Recommendation

### Primary: our own player engine on FFmpeg's libraries, importing hardware frames into wgpu

One Rust crate (`video`) owns demux, decode, clocking and audio. It hands the render engine planar YCbCr textures plus a colour description, and nothing else. One seek, step and loop implementation serves all platforms.

- **Demux and decode**: libavformat and libavcodec 9.1, LGPL build, linked dynamically, built by us with an allow-list of demuxers (mov, matroska, mxf, mpegts, avi) and decoders.
- **I/O**: a custom `AVIOContext` over our own read-only reader. It reads large blocks on a read-ahead thread, measures throughput, and exposes buffered seconds. FFmpeg's own protocols stay compiled out.
- **Hardware decode**: FFmpeg hwaccels. Configure in FFmpeg master lists VideoToolbox (H.264, HEVC, AV1, VP9, ProRes, ProRes RAW), D3D12VA and D3D11VA (H.264, HEVC, AV1, VP9), VAAPI, and Vulkan (the same four plus ProRes and ProRes RAW).
- **Audio**: `cpal` 0.18.2 (2026-08-16; CoreAudio, WASAPI, ALSA, PipeWire, PulseAudio). libavcodec decodes, libswresample resamples, a lock-free ring buffer feeds the callback. `rodio` 0.23.0 (2026-10-11) and `kira` 0.12.6 (2026-10-28) are mixers for games and add nothing a player needs.
- **Clock**: audio is master. Position is frames consumed plus the callback's playback timestamp; the presenter picks the frame for the next vblank and drops late ones. Clips without audio use a monotonic clock. 2× keeps sound through libavfilter's `atempo`; 4× and 8× and reverse are silent.
- **Seek**: seek to the sync sample at or before the target, flush, decode and discard to the exact pts. While the scrubber moves, decode key frames only and keep only the latest target; go exact on release. Step back comes from a bounded ring of recent frames, else one GOP is decoded again. Intra codecs (ProRes, XAVC-I, DNxHR) are trivial.
- **Posters and filmstrip**: the same engine as a one-frame job, rendered through the same shader chain at thumbnail size and read back. With the sample table in hand, a poster costs `moov` plus one key frame's byte range.
- **Warm pool**: 2–3 opened sessions for the neighbours, first frame decoded and half a second of audio buffered, so play starts at once.

Per platform, the frame path:

| OS | wgpu backend | Decode | Import |
|---|---|---|---|
| macOS | Metal | VideoToolbox hwaccel → `CVPixelBuffer` on an IOSurface | One `MTLTexture` per plane through `CVMetalTextureCache`, wrapped with `wgpu_hal::metal` `texture_from_raw` and `Device::create_texture_from_hal`. 4:2:0, 4:2:2 and 4:4:4 are all R8/RG8 or R16/RG16 planes. |
| Windows | DX12 | D3D12VA on wgpu's own `ID3D12Device` | `dx12` `texture_from_raw`, `Texture::with_plane_slice` (wgpu 30) for Y and CbCr, `Queue::add_wait_fence` (wgpu 30) for sync. Second route: D3D11VA, one GPU-side copy into a shared texture, opened on the D3D12 device and wrapped the same way. |
| Linux | Vulkan | VAAPI (Intel, AMD) mapped to DRM PRIME; Vulkan Video on NVIDIA | `vulkan::Device::texture_from_dmabuf_fd` (wgpu 30). For Vulkan Video, FFmpeg's `AVVulkanDeviceContext` is built on wgpu's `VkDevice` and `AVVkFrame` images are wrapped directly, with the queue-family transfer added to `TextureBarrier` in wgpu 31. |
| All | any | Software decode, or hardware decode with no import path | `Queue::write_texture` per plane. One CPU-to-GPU copy. |

None of these paths was run for this report. The wgpu calls are named in its changelog; the FFmpeg-side structures and `CVMetalTextureCache` are from memory. Spikes 1–3 exist to prove them.

The upload path is built first. It is the only path for ProRes and DNxHR on Windows and Linux, for 10-bit H.264, and for 4:2:2 on GPUs that cannot decode it, and every import failure lands on it.

wgpu grew these hooks during 2026. `create_texture_from_hal` gained `initial_state` in v30.0.0 because the old behaviour "affected zero-copy hardware-decoded video imports"; v30 also added DMA-BUF import, DX12 plane slices and cross-API fences; v31 added NV12 and P010 on Metal. Others are on this path, but each wgpu major release changes these `unsafe` hal calls.

**Against speed.** The decoders are the hardware decoders the Swift app uses today. We gain control AVPlayer withheld: read-ahead sized for a NAS, key-frame-only reads while scrubbing, exact byte ranges for posters, and a frame handed straight to our shader. We lose what AVPlayer did unasked: sync, rate changes, audio device changes, sleep and wake, HDR tone mapping. Rebuilding that is the main cost of this choice.

**Against clean.** Every source is opened read-only through our reader; FFmpeg has no file protocol of its own to write with. Muxers run only in export, through our writer, into a folder the user picked. The playback path contains no proxy and no transcode. The fixture-tree hash test carries over unchanged.

### Fallback: ship no decoders — OS stacks behind the same trait

If counsel rules out distributing FFmpeg's HEVC code, or frame import proves unreliable on a platform, the `FrameSource` trait gets OS implementations: VideoToolbox and AVFoundation on macOS, Media Foundation with a DXGI device manager on Windows, the distro's GStreamer on Linux. The render engine sees the same planes and colour description. The cost is three engines, and on Windows the loss of ProRes, DNxHR, MKV and 10-bit H.264. The two can be mixed per platform.

### Metadata scan without a decoder

MP4 and MOV files get our own box walker in safe Rust: read a 64 KB prefix, walk top-level box headers, seek past `mdat`, read `moov` wherever it sits. That is two to four reads per file. `mp4-atom` 0.17.1 or `re_mp4` 0.6.0 can supply typed boxes; vendor atoms need our own code either way.

- Standard: `mvhd`, `tkhd` (rotation), `mdhd`, `stsd` sample entry with `colr`, `hvcC`/`avcC`/`av1C` (profile, bit depth, chroma), `pasp`, `clap`, `mdcv`/`clli`, the first `stts` entry. `stsz`, `stco` and `ctts` payloads are skipped at scan time; they are the megabytes in a long clip's `moov`.
- Vendor: `udta` (`©mak`, `©mod`, Canon `CNTH`/`CNCV`, DJI strings), `meta`/`keys`/`ilst` (`com.apple.quicktime.*`, Panasonic's `com.panasonic.Semi-Pro.metadata.xml`).
- Sony embeds its XML in the MP4 as well as beside it; an ExifTool forum dump of a Sony MP4 shows `CaptureGammaEquation` in the embedded packet. S-Log detection would then work for clips copied without `XDROOT`. The sidecar reader stays for MXF.
- Not known: which atom AVFoundation surfaces as `LogTransferFunction` for Apple Log. It needs a sample file (spike 5).
- MXF, MKV, MTS and AVI go through libavformat on the same bounded reader with a hard byte budget.

### Export

Decode, the same wgpu chain, encode through FFmpeg: `hevc_videotoolbox`, `h264_videotoolbox` and `prores_videotoolbox` on macOS; NVENC, Quick Sync, AMF, Media Foundation or the D3D12 encoders on Windows; VAAPI or Vulkan encoders on Linux. Audio is stream-copied when the clip is not trimmed. The intermediate codec on Windows and Linux is DNxHR (FFmpeg's native `dnxhd` encoder); ProRes there is a licence question (below).

### iPadOS, iOS, Android

iOS and iPadOS reuse the macOS path whole: VideoToolbox hwaccel, IOSurface, Metal, `cpal` on CoreAudio. FFmpeg must ship as embedded dynamic frameworks to stay within the LGPL. Android decodes through FFmpeg's MediaCodec wrappers and `cpal` on AAudio, but wgpu 31's changelog has no AHardwareBuffer import, so zero-copy there is our own hal code. Phone decoders rarely handle 4:2:2 (from memory, unverified), so some camera files may not play smoothly on Android.

## Format coverage

HW = hardware decode with a GPU-resident frame. SW = libavcodec on the CPU, then upload.

| Codec | macOS (Apple Silicon) | Windows | Linux |
|---|---|---|---|
| H.264 8-bit 4:2:0 | HW | HW | HW |
| H.264 10-bit, 4:2:2 (XAVC S-I, older Lumix) | SW. FFmpeg ticket 11216 reports VideoToolbox refusing it on an M1 Pro | HW on NVIDIA RTX 50 and newest Intel per Adobe; else SW | Same hardware; else SW |
| HEVC 8/10-bit 4:2:0 | HW | HW | HW |
| HEVC 10-bit 4:2:2 | HW (`PLAN.md` says M3 and later; M1 from memory, unverified) | HW on Intel 10th gen and later and NVIDIA RTX 50; AMD lists 4:2:0 only through RX 7000; else SW | Intel through VAAPI; others unverified; else SW |
| ProRes 422 / 4444 | HW through VideoToolbox | SW; `prores_vulkan` (new in FFmpeg 8.1) to be tried | SW; `prores_vulkan` |
| AV1 | HW on M3 and later, else SW (dav1d) | HW on recent GPUs, else SW | Same |
| VP9, MKV/WebM | HW or SW | HW or SW | HW or SW |
| DNxHD / DNxHR, CineForm | SW | SW | SW |
| MXF (XAVC-I, XF-AVC) | as its codec | as its codec | as its codec |
| ProRes RAW | FFmpeg decoder since 8.0, VideoToolbox and Vulkan hwaccels; output is Bayer (from memory), so debayer and colour are ours | Same, without VideoToolbox | Same |
| Blackmagic RAW | Vendor SDK only | Vendor SDK | Vendor SDK |
| RED R3D | Vendor SDK only | Vendor SDK | Vendor SDK |
| Canon CRM | None | None | None |

What is realistic for the RAW codecs: ProRes RAW as a preview-quality second-phase feature. BRAW and R3D as optional, separately loaded plugins; Gyroflow 1.7.0 ships BRAW SDK 6.0.0 and R3D SDK 9.2.1. Canon CRM stays "preview not available": Gyroflow's own notes list it under files it "can't play". Software decode of 4K 4:2:2 10-bit HEVC at 50/60 fps is not assured on mid-range CPUs (not measured); the app must say so, as it does for a slow network.

## Licensing and distribution

**FFmpeg.** Build without `--enable-gpl` and `--enable-nonfree`; that gives LGPL 2.1 or later. FFmpeg's own checklist then asks for dynamic linking, the exact source and build configuration published beside the download, credit in the about box and EULA, and no clause forbidding reverse engineering. Ship the libraries in the app bundle (macOS, signed with the app's Team ID), beside the executable (Windows), and inside the AppImage or Flatpak (Linux). `ffmpeg-sys-next`'s `build` feature implies `static`, so we do not use it; we build in CI and point the crate at the result. x264 and x265 are GPL and are not needed: encoding goes to hardware. dav1d is BSD (from memory).

**HEVC patents.** Access Advance's July 2026 programme overview lists "All HEVC Software" at $1.00 per copy in Region 1 (US, EU, UK, Japan and others) and $0.50 elsewhere, with a $25,000 annual credit for compliant licensees, and a footnote excluding "certain types of HEVC Software". A second pool, the former Via LA HEVC/VVC pool, was acquired by Access Advance in December 2025 and runs as VCL Advance. Every HEVC hwaccel in FFmpeg's configure selects the native `hevc_decoder`, so any FFmpeg build that plays HEVC contains a software HEVC decoder. FFmpeg's legal page says of commercial products: "You might have a problem here." Free players ship it regardless; a sold product is a more visible target. The owner needs counsel's answer before release. The three options are: take the licences, accept the exposure, or use the fallback for HEVC. Hardware decode through DXVA, VAAPI or VideoToolbox is widely treated as covered by the device maker's licence, and browsers ship HEVC on that basis only (from memory, unverified; not legal advice).

**H.264 and AAC.** Via LA pools; most H.264 patents have expired and the AVC licence has a free volume tier (from memory, unverified).

**AV1, VP9.** Royalty-free from their authors. Access Advance announced an "exploratory phase" for an AV1/AV2 device and software pool in 2026.

**ProRes.** Apple keeps a list of authorised products and asks that others contact its ProRes office. FFmpeg's `prores_ks` and `prores_aw` encoders are reverse-engineered and unlicensed. On macOS, `prores_videotoolbox` is Apple's own encoder. On Windows and Linux, default to DNxHR and leave ProRes export off unless the owner obtains Apple's licence. Decoding ProRes with FFmpeg carries the same question at lower heat.

**Vendor RAW SDKs.** Proprietary, behind registration. Blackmagic's notes recommend bundling the runtime libraries; the developer licence restricts redistributing the SDK itself. RED's terms were not read. Keep both out of the core binary.

## Constraints on other areas

1. **One wgpu version in the whole dependency graph, 30.0 or later, 31.x targeted.** Devices cannot be shared across wgpu versions. The hal import calls break at each major release (roughly quarterly), so they live in one small crate.
2. **The app, not the UI toolkit, creates the GPU device and picks the backend**: Metal on macOS, DX12 on Windows, Vulkan on Linux. Video needs `Device::as_hal`, and on Vulkan needs extra extensions enabled at device creation (external memory, DMA-BUF, video decode). A UI framework that hides its device, or renders with something other than wgpu, must offer a zero-copy way to show an app-owned texture or a native child surface.
3. **Features to request**: `TEXTURE_FORMAT_16BIT_NORM`, `TEXTURE_FORMAT_NV12`, `TEXTURE_FORMAT_P010`, and on Linux `VULKAN_EXTERNAL_MEMORY_FD` and `VULKAN_EXTERNAL_MEMORY_DMA_BUF`. Do not build on `Features::EXTERNAL_TEXTURE`: wgpu 31 supports it on DX12 and Metal only.
4. **Frame contract for the render engine**: one to three plane textures (R8/RG8 or R16/RG16; two-plane from hardware, three-plane from software) plus `ColorDesc` — matrix (601, 709, 2020), range, primaries, transfer, chroma siting, bit depth and its alignment in the 16-bit word, rotation, crop, pixel aspect, mastering and content light levels. The engine's first stage does YCbCr → R′G′B′ itself. Log decode comes directly after, in float, with no sRGB-encoded intermediate before it. 4:2:2 from D3D12 may arrive packed (Y210) and need a view trick or a GPU copy.
5. **Thumbnails use the same shader chain** as playback, offscreen, so the grid matches the viewer.
6. **Presentation**: the video presenter needs a vsync-paced callback and must be able to redraw the video without a UI layout pass. HDR later needs its own surface configured through `SurfaceConfiguration::color_space` (wgpu 30); v1 tone-maps PQ and HLG to SDR in the shader.
7. **Crash containment**: `PLAN.md` puts image decoding in an XPC service. FFmpeg parsing untrusted files in-process is the same risk; scan and thumbnail decode should be able to run in a helper process.
8. **Scan and database**: the scan stores codec fourcc, bit depth, chroma format, `ColorDesc` and the raw log evidence, as `ClipColorEvidence` does today.

## Spikes

1. **macOS zero-copy.** FFmpeg 9.1 VideoToolbox → `CVPixelBuffer` → wgpu 31 Metal planes → a trivial YCbCr shader. Clips: 4K60 HEVC 10-bit 4:2:0, a Sony or Canon 4:2:2 10-bit clip, 4K ProRes 422 HQ. Pass: no dropped frame in 60 s on an M1-class Mac, no pixel-buffer lock in a trace, first frame within 100 ms of open on a local SSD.
2. **Windows import.** D3D12VA frames on wgpu's device through `texture_from_raw` and `with_plane_slice`. Pass: 4K60 P010 without drops or readback on one Intel, one AMD and one NVIDIA machine, and a 4:2:2 clip displayed correctly on Intel or RTX 50. Fail: measure the D3D11VA shared-handle route.
3. **Linux import.** VAAPI → DRM PRIME → `texture_from_dmabuf_fd` on Intel and AMD; FFmpeg Vulkan Video on wgpu's `VkDevice` on NVIDIA. Pass: 4K60 10-bit on all three. Also measure the upload path alone: pass at 4K60 P010 on a discrete GPU and 4K30 on an integrated one.
4. **Seek, scrub and NAS.** Custom `AVIOContext`. Pass: 1,000 random exact seeks per codec (long-GOP HEVC, H.264, ProRes, XAVC-I MXF) hash-equal to linear decode; key-frame scrub p95 under 50 ms and exact seek p95 under 150 ms locally; on a link throttled to 100 Mbit, first frame of a 100 Mbit/s clip within 300 ms and "network too slow" raised within 2 s on a 400 Mbit/s clip; a poster reads no more than `moov` plus one key frame.
5. **Scan parser.** The box walker over the owner's corpus (Sony, Panasonic, Canon, Fuji, DJI, iPhone Apple Log). Pass: date, duration, frame rate, size, codec, bit depth and `colr` equal to the Swift app's stored values on every file; the same `LogDetector` outcome; a median of three reads and 256 KB per file; the Apple Log atom identified.
6. **Audio clock.** `cpal` 0.18 as master. Pass: audio-video offset within ±20 ms over ten minutes, across a device change and a sleep and wake; no glitch on seek; loop seam of at most one frame.

## Sources

- crates.io API, read 2026-12-12: https://crates.io/api/v1/crates/ffmpeg-next (and the same path for `ffmpeg-sys-next`, `ffmpeg-the-third`, `rsmpeg`, `gstreamer`, `libmpv2`, `vlc-rs`, `objc2`, `objc2-av-foundation`, `objc2-video-toolbox`, `objc2-core-video`, `windows`, `wgpu`, `gpu-video`, `vk-video`, `rav1d`, `re_mp4`, `mp4-atom`, `mp4parse`, `symphonia`, `openh264`, `cpal`, `rodio`, `kira`)
- FFmpeg releases and news: https://ffmpeg.org/download.html · https://ffmpeg.org/index.html
- FFmpeg hwaccel list: https://raw.githubusercontent.com/FFmpeg/FFmpeg/master/configure
- FFmpeg licence and checklist: https://ffmpeg.org/legal.html
- wgpu changelog and features: https://raw.githubusercontent.com/gfx-rs/wgpu/trunk/CHANGELOG.md · https://raw.githubusercontent.com/gfx-rs/wgpu/v31.0.1/wgpu-types/src/features.rs
- Binding READMEs: https://github.com/zmwangx/rust-ffmpeg · https://github.com/shssoichiro/ffmpeg-the-third · https://github.com/larksuite/rsmpeg
- Gyroflow: https://github.com/gyroflow/gyroflow/releases/tag/v1.7.0 · https://raw.githubusercontent.com/gyroflow/gyroflow/master/Cargo.toml
- mpv render API: https://raw.githubusercontent.com/mpv-player/mpv/v0.42.0/include/mpv/render_d3d11.h · https://raw.githubusercontent.com/mpv-player/mpv/master/include/mpv/render.h
- gpu-video README: https://docs.rs/crate/gpu-video/0.5.0/source/README.md
- GStreamer 1.28 (through a search summary): https://gstreamer.freedesktop.org/releases/1.28/
- cpal hosts: https://github.com/RustAudio/cpal
- HEVC Advance programme overview, July 2026: https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf
- Access Advance on VCL Advance and the rate deadline: https://accessadvance.com/2026/01/27/access-advance-extends-hevc-advance-rate-increase-deadline/
- Apple ProRes authorised products (through a search summary): https://support.apple.com/118584
- 4:2:2 hardware decode (read through search summaries, not the pages themselves): https://www.intel.com/content/www/us/en/support/articles/000057555/graphics.html · https://blogs.nvidia.com/?p=81457 · https://www.amd.com/en/products/graphics/radeon-for-creators/video-editing.html · https://trac.ffmpeg.org/ticket/11216
- Sony in-file XML: https://exiftool.org/forum/index.php?msg=71053
- Blackmagic RAW SDK (through a search summary): https://www.blackmagicdesign.com/developer/products/braw
