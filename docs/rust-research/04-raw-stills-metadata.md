# 04 — Still-image decode, RAW, metadata, XMP, thumbnails

Research date 2026-12-12. Versions and dates come from crates.io, GitHub releases, and GitHub commit logs read that day. Anything marked *(unverified)* is from memory or a secondary source.

## 1. Requirements: what ImageIO and CIRAWFilter do today

In the Swift app, Apple's frameworks do the following work, and the Rust rewrite has to replace each piece:

| Job | Swift today | Where |
|---|---|---|
| Pass B metadata | 256 KB → 512 KB → 1 MB prefix ladder into an incremental `CGImageSource`; DateTimeOriginal + **OffsetTimeOriginal**, make/model, orientation, pixel size, embedded XMP (rating, label, keywords); stops early on JPEG/PNG that cannot gain EXIF; whole-URL fallback for stragglers | `Ingest/ImageHeaderReader.swift` |
| Grid thumbnail (512 px, JPEG q0.8) | RAW: `CreateThumbnailFromImageIfAbsent` = embedded JPEG; one slow retry if the preview is under half the tier. JPEG/HEIC/PNG/TIFF: full decode. EXIF orientation applied. HDR decoded to SDR | `Media/ImageThumbnailer.swift` |
| Loupe/full (3200/4096, HEIC) | `CIRAWFilter` decoder v9 (v9.dng avoided: scaled-decode bug), `scaleFactor` during demosaic, highlight recovery, vendor lens correction, Apple's per-body NR/sharpening defaults; Lanczos for non-RAW; Display P3 output | `Media/CoreImageStillRenderer.swift` |
| Edit engine base | `CIRAWFilter` with in-decoder WB/exposure (pre-matrix, ≤7.5 ms p95 per change because the demosaic is cached), `linearSpaceFilter` hook for highlights/shadows, `extendedDynamicRangeAmount` to keep values >1.0, `boostAmount` (tone curve) | `docs/DEVELOP.md` |
| Support check | `supportedDecoderVersions` per file → honest "embedded preview only" state | renderer |
| XMP sidecars | `CGImageMetadata` read/merge/atomic write; preserves foreign properties; `crs:` written only when absent or still ours (`mirume:crsHash`); `dc:subject` and `lr:hierarchicalSubject` kept in step; `IMG.xmp` and `IMG.CR3.xmp` naming | `Media/XMPSidecar.swift` |
| Robustness | Decoding in an XPC service, because ImageIO crashes on malformed files | PLAN.md |

Measured constraints that carry over: about 8 ms per file open on the NAS, about 43 MB/s for 1 MiB reads, about 2 MB/s effective for 64 KiB reads. A good per-file read is one or two large contiguous reads. One 24 MP RAW decode held about 1.4 GB in Core Image.

## 2. Candidates

### 2.1 RAW decoders

| Candidate | Version / date seen | Licence | Coverage, Dec 2026 | Notes |
|---|---|---|---|---|
| **LibRaw** (C++) via own bindgen `-sys` | 0.22.0 (GitHub release 2026-01-13), 0.22.3 (2026-10-26); **snapshot 202611** (changelog 2026-11-04); `master` active 2026-12-11 | **LGPL-2.1 or CDDL-1.0** | 1,284 cameras in 0.22. The 202611 snapshot adds **Nikon HE/HE\*** (Z6III, Z8, Z9, Zf), Canon R6 III/C50, Sony A7 V/A7R VI/RX1R III, Fuji GFX100RF/X-E5/X-T30 III, Nikon Z5II/ZR, OM-3/OM-5 II, Panasonic S1 II, Ricoh GR IV. **Sony ARW6** lossy decoder merged 2026-07-18 (PR #824). DNG 1.7 JPEG-XL only through the optional Adobe DNG SDK integration. Canon H.265 and JXL previews are surfaced. | Fastest route to coverage. OpenMP-parallel decoders. Its `dcraw_process` pipeline is dated: use only `unpack` plus metadata. **Large attack surface**: six TALOS-2026 reports were fixed in 0.22.1, and many CRX/X3F/DNG overflow fixes landed through 2026. HE decode needs about 400 MB of scratch for 45 MP. |
| **rawler** (pure Rust, dnglab) | 0.8.0 (2026-08-30); main active 2026-12-09 | **LGPL-2.1** | About 860 rows in `SUPPORTED_CAMERAS.md`, including R6 III, R5 II, Z6III/ZR (lossless only), A7 V, A7R VI, GFX100RF, X-T30 III, IQ4 150MP, X2D II (main). **ARW6 merged on main 2026-10-26, unreleased.** **No Nikon HE** (PR #835 open). JXL-compressed DNG through `jxl-oxide`. Cannot decode the HEVC preview of a CR3 shot in HDR PQ. | Memory-safe, but about 200 `unwrap`/`panic` sites and no fuzz targets. `RawSource::new` **mmaps the whole file with `populate` + `WillNeed`**, so it reads every byte over SMB. Demosaic built in: bilinear, PPG, superpixel; Markesteijn for X-Trans. |
| rawloader + imagepipe | 0.37.2 / 0.5.1 (both 2026-08-15) | LGPL-2.1 / **LGPL-3.0-only** | rawler forked from rawloader and has moved well past it | No reason to choose it over rawler. |
| RawSpeed (darktable, C++) | `develop` active 2026-12-09 | LGPL-2.1 | **No CR3 decoder** (darktable uses LibRaw for CR3); A7R VI issue open since 2026-07 | Fuzzers in the repository. Rule out as the primary decoder. |
| Adobe DNG SDK (C++) | 1.7.1 build 2611, 2026-06-09 (Adobe page, via search) | Adobe DNG SDK licence, permissive *(the text could not be found for 1.7.1; read the copy inside the archive)* | DNG only. Reference implementation of opcodes, JXL DNG, ProfileGainTableMap (ProRAW) | In OSS-Fuzz (`dng_sdk`). Use it only through LibRaw's optional integration, for DNG 1.7. |
| **Core Image `CIRAWFilter`** via `objc2-core-image` 0.3.2 (2025-10-04) | macOS 27 list published 2026-12-04, about 830 bodies including A7 V, A7R VI, ZR, Z5II, R6 III, X-T30 III | OS | HE NEF is not mentioned; one third-party claim says RAW 9 decodes it *(unverified)*. The macOS 26 list footnoted A7 V as "lossless compressed only"; the 27 list does not. | Current quality reference. Apple platforms only. RapidRAW (Rust, AGPL) already ships it as an optional "RAW 9" path that renders to extended-linear float. |
| WIC + Raw Image Extension | Store listing names LibRaw as its engine; v2.5.x *(version unverified)* | OS (free Store add-on) | Same as LibRaw, released later | Nothing gained over bundling LibRaw directly. |
| Vendor SDKs (Canon EDSDK/CDSDK, Nikon NEF SDK, Sony) | not checked | NDA / per-vendor | per vendor | Separate legal agreements, no Linux, closed binaries. Not worth it. |

**Rust bindings to LibRaw:** `libraw-rs` 0.0.4 (2021, LibRaw 0.20) is dead. `rsraw` 0.1.1 (2026-03-21, MIT, 21 stars) vendors a LibRaw copy. Write our own thin `-sys` crate with bindgen plus `cc` against a pinned LibRaw commit. That is about 1–2 weeks of work and lets us track snapshots.

**Patent flags:** Nikon HE/HE\* is intoPIX TicoRAW, which is JPEG XS based and patented. The dnglab maintainers declined to ship a decoder for this reason (issue #591). LibRaw ships one; whether it holds a licence is *unknown*. The embedded preview of a Canon CR3 shot in HDR PQ is HEVC, which brings the same patent question as HEIC (§2.4).

### 2.2 After decode: what CIRAWFilter did for us

| Stage | Options | Licence |
|---|---|---|
| Bayer demosaic | **RCD**: reference code GPL-3.0 (LuisSR, 2017), but the algorithm is published, so a clean-room port is possible. AMaZE: RawTherapee, GPL *(unverified)*. PPG/VNG/AHD/DCB: in LibRaw (DCB is BSD-3) and partly in rawler. | Choose a clean-room RCD on the GPU |
| X-Trans demosaic | **Markesteijn** 1-/3-pass: in LibRaw (LGPL/CDDL) and rawler (LGPL); LibRaw fixed X-Trans tiling bugs in 2026 | Port from LibRaw under CDDL |
| Camera colour | DNG ColorMatrix1/2 + ForwardMatrix for two illuminants. LibRaw's `adobe_coeff` table and rawler's `data/cameras/*.toml` (A/D65 matrices) carry them per body. A DNG carries its own. DCP (HueSatMap/LookTable, public format in the DNG spec): Adobe's own DCPs may not be redistributed *(unverified)*. | Factual data, used by dcraw/LibRaw for 20 years |
| Highlight reconstruction | LibRaw modes (clip, blend, rebuild) are crude. The darktable "inpaint opposed" and "guided laplacian" designs are good but the code is GPL-3: reimplement from their description. | Our own |
| Baseline exposure / tone | DNG `BaselineExposure`; vendor DR modes (Fuji DR200/400, Canon HTP, Nikon ADL) deliberately underexpose the raw and need per-vendor offsets read from MakerNotes. Tone curve: our own filmic/sigmoid, or one fitted per body to the camera JPEG. | Our own |
| Lens correction | **Embedded vendor data**: Sony, Fujifilm and Olympus/OM in MakerNotes; Panasonic RW2; DNG `WarpRectilinear`/`FixVignetteRadial` opcodes (Leica, Ricoh, DJI, Apple). darktable reads several of these *(per-vendor list unverified)*. **lensfun**: library LGPL-3, database **CC BY-SA 3.0**; last tagged release v0.3.4 (2023-07-12), database still updated (2026-12-07). Pure-Rust port `lensfun` 0.7.0 (2026-04-19, LGPL-3.0-or-later). | Embedded first; lensfun data for adapted lenses |
| Noise reduction | Estimate noise from the raw itself (wavelet MAD per channel), so no per-body database is needed. darktable's noise-profile data is GPL *(unverified)*. | Our own |

### 2.3 Embedded previews and bounded reads

General pattern: the 256 KB prefix holds the IFDs or boxes that give each preview's **offset and length**. One more contiguous ranged read then fetches the preview's bytes. Store `(offset, length, w, h, codec)` per preview in the database at Pass B, so later thumbnail and full-view reads need no re-parse.

| Format | Medium preview, best for the 512 px grid | Large preview, for instant full view |
|---|---|---|
| CR3 | `PRVW` 1620×1080 JPEG in a `uuid` box before `mdat` *(from memory)* | full-size JPEG in track 1 inside `mdat`. **HDR PQ: HEVC, not JPEG** (dnglab CR3_STATE; LibRaw "H265 (Canon) thumbnail") |
| CR2 | IFD1 small JPEG | IFD0 full-size JPEG |
| NEF | about 640 px in the MakerNote PreviewIFD *(from memory)* | full-size JpgFromRaw in a SubIFD |
| ARW | 1616×1080 PreviewImage on most bodies *(from memory)*; half a 4K screen | larger on some bodies only, so the "instant" view is soft on Sony |
| RAF | — | JPEG directly after the 160-byte header (offset in header) |
| RW2 / ORF / PEF | JpgFromRaw (RW2 tag 0x2E) / MakerNote preview / IFD preview | same |
| DNG | PreviewIFD SubIFDs; DNG 1.7 previews may be **JPEG XL** | ProRAW: large JPEG or JXL preview |
| IIQ / 3FR | small previews only *(from memory)*, so a half-size raw decode is the fallback | — |
| HEIC | `thmb` item (about 320 px) | primary: 512×512 HEVC grid tiles |
| PSD/PSB | Image Resource 1036 JPEG thumbnail (about 160 px) near the start | composite sits at the **end** after the layers (and only when "maximize compatibility" was on), so it cannot be a bounded read |
| JPEG | EXIF thumbnail is 160×120, too small | decode with **DCT-domain scaling** (1/2, 1/4, 1/8) |

For the grid, prefer the medium preview: about 300 KB instead of 3–6 MB per file, which is roughly a tenfold cut in NAS traffic. Apply the RAW container's orientation to the preview. The JPEG inside is usually stored unrotated.

### 2.4 Raster decoders, resizing, cache encoding

| Need | Candidate (version, date, licence) | Notes |
|---|---|---|
| JPEG decode | **turbojpeg** 1.5.1 (2026-07-25, Unlicense/MIT wrapper; libjpeg-turbo IJG/BSD/zlib); **zune-jpeg** 0.5.15 (2026-10-19, MIT/Apache/Zlib); jpeg-decoder 0.3.2 (2025-06, being superseded); libjpeg-turbo-rs 0.10.2 (2026-12-12, pure-Rust port, young) | Only turbojpeg has **DCT scaling** (`ScalingFactor`); zune-jpeg has none (checked in source). Use turbojpeg for previews, zune-jpeg for cached tiles. |
| JPEG encode (cache) | **mozjpeg** 0.10.13 (2025-02-18, IJG/BSD); turbojpeg | jpegli would be about 25–35% smaller *(unverified)*, but the Rust options are `jpegli` 0.1.0 (2024, stale) or imazen's `jpegli-rs`, which is **AGPL**. |
| HEIC/HEIF | OS: ImageIO (Apple); WIC + HEIF/HEVC Store extensions (Windows; the HEVC extension is paid unless the OEM installed it *(unverified)*). **libheif-rs** 3.0.0 (2026-08-18, MIT) over **libheif 1.23.7 (LGPL) + libde265 (LGPL)**. New pure-Rust decoders: heic-decoder 0.1.1, heif-oxide 0.2.0, heic-rs 0.1.5, heifer 1.3.0, all MIT/Apache and all from 2026, all immature; imazen `heic` is AGPL. | HEVC patent pools (Access Advance, Via LA) apply to *any* in-app decoder. Use the OS decoder; on Linux, link the distro's libheif dynamically. |
| AVIF | `dav1d` 0.12.1 (2026-11-28, MIT; dav1d BSD-2); `image` with `avif-native`; rav1d | Royalty-free. |
| JPEG XL | **`jxl` 0.8.0 (libjxl/jxl-rs, 2026-10-19, BSD-3)**, the decoder Chrome and Firefox use; jxl-oxide 0.12.6 (2026-05-29, MIT/Apache, used by rawler). **jpegxl-rs 0.17.0 is GPL-3.0-or-later; avoid.** | Needed for ProRAW JXL and DNG 1.7 previews. |
| PNG / TIFF / WebP | png 0.18.1; **tiff 0.11.3** (2026-02-10, MIT; BigTIFF, 16-bit, tiles); image-webp 0.2.5 (2026-12-02) | TIFF: use a reduced-resolution SubIFD when one exists; otherwise decode strip by strip and decimate. |
| PSD/PSB | zune-psd 0.5.1 (2026-01-24), psd 0.3.5 (2024) — composite only, PSB support unclear *(unverified)* | Thumbnail from resource 1036, otherwise the composite (full read). |
| Umbrella | **image** 0.25.10 (2026-03-10, MIT/Apache): zune-jpeg, png, tiff, image-webp, AVIF via dav1d; has `Limits` | Use for the long tail only. Call the specialised crates directly on hot paths (DCT scaling, f16, ranged reads). |
| Colour management | moxcms 0.9.3 (2026-12-11, BSD-3/Apache, pure Rust); lcms2 6.3.0 (MIT) | Embedded ICC (Adobe RGB, ProPhoto) has to be honoured. |
| Resize | **fast_image_resize** 6.2.0 (2026-11-20, MIT/Apache); pic-scale 0.7.16 (2026-12-10, BSD-3/Apache, f16/f32) | Both are SIMD and maintained. |
| HDR gain maps | ultrahdr-core 0.6.0 (2026-07-24, Apache-2.0: ISO 21496-1 and Ultra HDR math, no codecs) | Apple HEIC: auxiliary `hdrgainmap` image. ISO 21496-1: JPEG MPF + XMP / `tmap` item in HEIF and AVIF / `jhgm` in JXL. The grid ignores them (SDR); only the full view needs them. |

**Thumbnail cache format:** use **JPEG** for both tiers on every platform. Decode speed is what a scrolling grid needs, and JPEG decodes fastest of the candidates. HEIC encoding off Apple means x265 (GPL) plus patents. WebP, AVIF and JXL are smaller but decode several times slower *(spike 6)*. Expect roughly 35–45 KB per 512 px tile, against 25 KB for HEIC today.

### 2.5 Metadata

| Crate | Version / date / licence | Fit |
|---|---|---|
| **kamadak-exif** | 0.6.2, 2026-11-05, BSD-2 | `Reader::read_raw` on a TIFF/EXIF blob, `read_from_container` for JPEG/TIFF/HEIF/PNG/WebP; has `OffsetTimeOriginal`. Mature. No MakerNotes. |
| **nom-exif** | 3.8.0, 2026-09-07, MIT (crates.io shows "non-standard" because of `license-file`; the file is MIT) | Also handles CR3, RAF, IIQ, HEIC and video. Fuzzed with cargo-fuzz. Async. Good second opinion. |
| little_exif | 0.6.23, 2026-01-13 | A writer, which this app has no use for. |
| rexiv2 / gexiv2 | 0.10.0 (2023), GPL-3 | Exiv2 is GPL unless bought commercially. Avoid. |
| ExifTool | Perl, Artistic/GPL, run as a separate process | Fine as a debugging oracle. Too slow and too heavy to ship for scanning. |

Lens model: EXIF `LensModel` (0xA434) covers modern bodies. Older bodies need MakerNote lens IDs, which LibRaw and rawler both parse.

### 2.6 XMP sidecars

| Option | Version / date / licence | Assessment |
|---|---|---|
| **xmp_toolkit** (Adobe's binding over the C++ XMP Toolkit SDK) | 1.12.1, 2026-03-19; repo active 2026-12-09; MIT/Apache, SDK BSD-3 | Full XMP data model: nested `crs:` structures (masks, looks), `rdf:Seq`/`Bag`/`Alt`, every shorthand form. Builds on macOS, Windows, Linux, iOS and Android. Needs Rust 1.96 or newer. **Use only `XmpMeta` from and to a string.** Never use the `XmpFile` APIs, which can embed XMP into originals. |
| xmp-writer (typst) | 0.3.3, 2026-04-21 | Write-only, so it cannot preserve foreign properties. Unsuitable. |
| quick-xml surgical edit | 0.42.0, 2026-08-22, MIT | Fallback: change only our own elements' bytes and keep everything else verbatim. Maximum fidelity, but RDF allows many syntactic forms. |

Embedded XMP in originals (ratings set by Lightroom) is read from the prefix: JPEG APP1 (including Extended XMP), TIFF tag 700, the ISOBMFF XMP `uuid`, and HEIF `mime` items. The bytes then go to `xmp_toolkit`.

### 2.7 Robustness

OSS-Fuzz has projects for libraw, libheif, libjxl, libjpeg-turbo, libwebp, dav1d, lcms, dng_sdk, libtiff, exiv2 and image-rs. RawSpeed fuzzes in its own repository. rawler has no fuzz targets. nom-exif uses cargo-fuzz.

The Rust equivalent of the XPC helper is a **pool of decode worker processes** (the same binary with a `--worker` flag) talking over local sockets, with pixels returned in shared memory. Sandboxing per platform:

- **Linux:** seccomp plus Landlock. GNOME's **glycin** does exactly this for Loupe, with memfd, unix sockets and namespaces. It is Linux-only and embeds its loaders in-process on other systems.
- **macOS:** a separately signed helper with its own App Sandbox entitlement and no file rights. The parent passes file descriptors or bytes.
- **Windows:** a job object for memory and CPU limits, plus a restricted token or AppContainer.
- **iOS:** third-party apps cannot spawn processes.
- **Android:** `android:isolatedProcess` services.

I could not verify current crate versions for `interprocess`, `ipc-channel` or `landlock`: crates.io rate-limited me.

## 3. Recommendation

| Sub-area | Primary | Fallback | Why (speed / clean) |
|---|---|---|---|
| Preview + metadata locator | **Our own pure-Rust container walker** (TIFF/IFD, ISOBMFF, RAF header, JPEG markers, PSD resources) on the 256 KB prefix; returns byte ranges; EXIF blob to **kamadak-exif** | **nom-exif** | Neither LibRaw nor rawler is built around bounded reads: rawler mmaps and pre-populates the whole file. Our walker is safe code over a bounded buffer and opens files read-only. |
| RAW decode (pixels) | **LibRaw at a pinned snapshot/master**, `unpack()` only, CDDL licence, inside the sandboxed worker | **rawler** in the same worker (pure Rust, for when LibRaw fails, and as a cross-check) | LibRaw has the best coverage of current flagships (HE, ARW6, R6 III). CDDL allows static linking into a closed-source app. Sandboxing covers its CVE history. |
| macOS/iPadOS base render | **CIRAWFilter** (linear output: `boostAmount = 0`, extended range, `scaleFactor`) as the default base on Apple platforms at launch | our own pipeline | Keeps today's quality on day one. RapidRAW shows the objc2 route works. |
| Our own pipeline (Windows, Linux, Android; later the default everywhere) | GPU: clean-room RCD / Markesteijn → highlight reconstruction → DNG matrices + per-body fitted look → embedded lens correction | LibRaw's AHD/DCB on CPU for export or headless | See §4. |
| Grid thumbnails | Medium embedded preview → turbojpeg at 1/2–1/8 DCT scale → fast_image_resize → **mozjpeg** q≈80 | Half-size raw decode in the worker (IIQ, previewless DNG) | Two reads per file, no demosaic. |
| Full-view instant | Large embedded preview (JPEG, HEVC through the OS, JXL through `jxl`), then the real render fades in | — | Same as today. |
| HEIC / HEVC | OS decoders (ImageIO, WIC) | Linux: the system libheif, loaded dynamically | Keeps HEVC patent exposure off us. |
| JXL / AVIF / PNG / TIFF / WebP | `jxl`, `dav1d`, `png`, `tiff`, `image-webp` | `image` crate | Rust or permissive licences. |
| XMP | **xmp_toolkit** (`XmpMeta` only), atomic temp file + rename, same `crsHash` guard | quick-xml surgical edit | Preserves foreign properties. Never touches originals. |
| Isolation | Worker pool: all pixel decoding, including pure Rust (panics, out-of-memory, hangs). Metadata walker in-process with `catch_unwind` and size caps | — | Contains crashes. The parent's I/O scheduler keeps control of NAS concurrency. |

## 4. The RAW quality gap and how to close it

Leaving `CIRAWFilter` means rebuilding everything after the decode. Here is how I rank the stages for a small team:

1. **Decode and coverage: solved by LibRaw.** It is close to Adobe and Apple, and only a few months behind them on public snapshots. The main risks are patents (HE) and LibRaw's release cadence (0.21 → 0.22 took about three years; the snapshots fill the gaps).
2. **Demosaic: tractable.** A clean-room RCD runs in milliseconds on the GPU and gets close to AMaZE. Markesteijn 3-pass handles X-Trans. Weeks of work.
3. **Highlights and baseline exposure: tractable, and they matter.** Clip-aware opposed-colour inpainting, plus vendor DR-mode exposure offsets. Without the offsets, Fuji DR400 and Canon HTP frames open two stops dark.
4. **Lens correction: mandatory.** Micro Four Thirds and many mirrorless lenses rely on software distortion correction. Parse the embedded data per vendor (about a week each), add DNG opcodes, and use lensfun data for adapted lenses (attribution and share-alike apply to the database only).
5. **Colour: the real gap.** Matrix-only rendering looks flat and hue-incorrect next to Capture One and Lightroom, whose per-body profiles took years to build. The pragmatic route is to fit a **per-body 2.5-D hue/saturation LUT plus tone curve against the camera's own embedded JPEG** across a sample set. This is our own data, automated per body, and gives "camera matching" without Adobe's DCPs. Also accept user-supplied DCP files.
6. **NR and sharpening:** estimate noise from the raw, use wavelet or non-local-means NR, and capture sharpening by deconvolution. Months to make good.

**Honest estimate:** with 1–2 people, darktable/RapidRAW level takes about 4–6 months. Matching Capture One's colour on the top 30 bodies is an ongoing programme measured in quarters.

**The hybrid's cost to consistency:** if macOS renders through CIRAWFilter while Windows uses our pipeline, the same recipe produces different base pictures: different demosaic, colour and NR. Since all edit tools operate on scene-linear data after the base stage, only the base differs. To manage that:

- store `base_engine` and its version in every recipe;
- render on a platform without that engine using ours, and mark the result;
- make our pipeline the default everywhere once spike 3 passes, and keep "Apple RAW" as an optional base characteristic on Apple platforms.

## 5. Licensing

| Component | Licence | Closed-source signed app? |
|---|---|---|
| LibRaw | LGPL-2.1 **or CDDL-1.0** | **Yes, under CDDL** (file-level copyleft: publish changes to LibRaw files). Also fine on iOS. |
| rawler | LGPL-2.1 | Only with dynamic linking or relinkable objects. Simplest: put it in the worker binary and either open-source that binary under LGPL or link a dylib. Static linking is not possible on the iOS App Store. |
| RawSpeed | LGPL-2.1 | as rawler |
| imagepipe | LGPL-3.0-only | avoid |
| libheif, libde265 | LGPL (v3 *unverified*) + **HEVC patents** | dynamic linking only; prefer the OS |
| lensfun | lib LGPL-3, DB CC BY-SA 3.0 | Data: yes, with attribution; changes to the DB are share-alike |
| RCD reference code, darktable, RawTherapee | GPL-3 | **No.** Clean-room only. |
| jpegxl-rs / jpegxl-sys | **GPL-3.0-or-later** | **No.** Use `jxl` (BSD-3). |
| imazen zen\*, jpegli-rs, heic | **AGPL** or commercial | **No.** |
| Exiv2 / rexiv2 | GPL | **No** |
| Adobe DNG SDK, XMP SDK | Adobe permissive / BSD-3 | Yes. Confirm the 1.7.1 licence text in the archive. |
| Nikon HE decoding | patented (intoPIX TicoRAW/JPEG XS) | **Legal question.** Ship LibRaw built without it, or use the OS decoder, until counsel answers. |
| Everything else recommended | MIT, Apache, BSD, Zlib, IJG | Yes |

## 6. Constraints on other areas

- **GPU edit engine:** the input contract is **unclipped scene-linear float (values above 1.0 kept)** in a fixed working space; f16 is enough. Optionally the CFA mosaic (u16) plus `RawMeta`: black/white levels per channel, CFA pattern including the 6×6 X-Trans grid, WB multipliers, two-illuminant matrices and ForwardMatrix, linearisation table, DNG opcodes, lens parameters, baseline and vendor exposure offset, active area/crop, orientation. **WB has to be applicable before the matrix**: the Swift work found this was more correct and cheap when the demosaic is cached. Budget: 45 MP is about 90 MB as a u16 mosaic and about 360 MB as RGBA f16. On macOS the CIRAWFilter path should hand over through an IOSurface/MTLTexture, not a CPU readback.
- **I/O and ingest:** workers never open paths. They receive bytes or read-only file descriptors from the parent's per-volume scheduler. **Do not mmap NAS files**: a file that changes or vanishes raises SIGBUS. Pass B persists preview byte ranges.
- **Database:** add columns for preview offsets/codec/size and `base_engine` + version in recipes and thumbnail keys. LibRaw/rawler versions belong in the cache-invalidation key.
- **Video:** HEVC decoding is shared (HEIC, CR3 HDR-PQ previews). Take one patent stance and one OS-decoder path.
- **Clean invariant:** extend the byte-identity CI test to the worker and to `xmp_toolkit` writes. Forbid `XmpFile` and any write-mode open in the media crates with a lint or grep test.

**iPadOS/iOS:** use CIRAWFilter as the primary engine. LibRaw under CDDL works in-process, but there is no helper process, so crash isolation is weaker. **Android:** no OS RAW engine; LibRaw in an isolated service, previews through the platform HEIF decoder.

## 7. Spikes

1. **Bounded preview extraction.** Rust locator over a 2,000-file mixed shoot on the NAS at 16-way concurrency. *Pass:* at least 95% of RAW grid tiles come from 2 reads or fewer and 1.5 MB or less per file; median under 30 ms per file; zero whole-file reads; orientation correct on every file.
2. **Decoder coverage and speed.** LibRaw 202611 and rawler main on a corpus of 40 bodies (raw.pixls.us, rawdb, the user's library), including HE, ARW6 lossy, CR3 C-RAW/HDR-PQ, X-Trans, GFX, IIQ and ProRAW JXL. *Pass:* LibRaw decodes at least 98%; `unpack` of 45 MP under 600 ms on Apple M-series with threads; the worker's peak memory under 1.5 GB.
3. **Quality A/B.** Our pipeline (RCD/Markesteijn, highlight reconstruction, matrices plus fitted look, embedded lens correction) against CIRAWFilter v9 and the camera JPEG on 24 scenes and a colour chart, across 6 bodies. *Pass:* median ΔE2000 under 3 against the camera JPEG on the chart patches; no zipper or maze artefacts at 200% in the owner's blind review; distortion residual under 0.2% on MFT/Fuji test frames.
4. **Crash containment.** Feed the OSS-Fuzz LibRaw corpus plus truncated and bit-flipped files through the worker pool. *Pass:* the app survives every worker crash or hang; worker restart under 50 ms; throughput penalty under 10% against in-process decoding.
5. **XMP round-trip.** 500 real sidecars from Lightroom, Capture One, Bridge, darktable and Immich: set the rating through `xmp_toolkit`. *Pass:* a semantic RDF diff shows only `xmp:Rating` and `mirume:*` changed; Lightroom Classic reads the result and keeps its `crs:`.
6. **Cache format.** 512 px tiles as mozjpeg q80, WebP, AVIF and JXL. *Pass:* the chosen format decodes in under 2 ms p95 per tile on the slowest target machine and is 45 KB or less at the median.

## 8. Sources

- LibRaw releases, changelog, ARW6 PR: https://github.com/LibRaw/LibRaw/releases · https://github.com/LibRaw/LibRaw/blob/master/Changelog.txt · https://github.com/LibRaw/LibRaw/pull/824 · https://github.com/LibRaw/LibRaw/blob/master/COPYRIGHT
- dnglab/rawler: https://github.com/dnglab/dnglab/releases · https://github.com/dnglab/dnglab/blob/main/SUPPORTED_CAMERAS.md · https://github.com/dnglab/dnglab/blob/main/CR3_STATE.md · issues https://github.com/dnglab/dnglab/issues/591 , /681 , /939 · PRs /825 , /835 · https://crates.io/crates/rawler
- RawSpeed: https://github.com/darktable-org/rawspeed
- Apple RAW lists: https://support.apple.com/127493 (27) · https://support.apple.com/en-us/122870 (26)
- Windows: https://apps.microsoft.com/detail/9nctdw2w1bh8 · https://learn.microsoft.com/en-us/windows/win32/wic/-wic-rawguidelines
- Adobe DNG: https://helpx.adobe.com/camera-raw/desktop/dng-and-file-formats/digital-negative.html · https://community.adobe.com/questions-563/adobe-dng-sdk-terms-of-use-licensing-182173
- ProRAW JXL: https://www.macrumors.com/2024/09/09/iphone-16-pro-supports-jpeg-xl-format/ · https://petapixel.com/2024/09/18/why-apple-uses-jpeg-xl-in-the-iphone-16-and-what-it-means-for-your-photos
- RCD: https://github.com/LuisSR/RCD-Demosaicing · lensfun: https://github.com/lensfun/lensfun · https://crates.io/crates/lensfun
- darktable lens metadata: https://discuss.pixls.us/t/darktable-possibly-gets-dng-embedded-lens-correction/35074 · https://www.darktable.org/2026/08/darktable-5.6.1-released/
- RapidRAW: https://github.com/CyberTimon/RapidRAW
- XMP: https://github.com/adobe/xmp-toolkit-rs · https://crates.io/crates/xmp-writer
- Metadata: https://github.com/kamadak/exif-rs · https://github.com/mindeng/nom-exif
- Codecs: https://github.com/libjxl/jxl-rs · https://github.com/inflation/jpegxl-rs · https://github.com/strukturag/libheif · https://github.com/strukturag/libde265 · https://crates.io/crates/turbojpeg · https://crates.io/crates/zune-jpeg · https://crates.io/crates/mozjpeg · https://crates.io/crates/image · https://crates.io/crates/fast_image_resize · https://crates.io/crates/pic-scale · https://crates.io/crates/moxcms · https://crates.io/crates/ultrahdr-core · https://crates.io/crates/dav1d · https://crates.io/crates/tiff
- Sandboxing reference: https://gitlab.gnome.org/GNOME/glycin · OSS-Fuzz projects: https://github.com/google/oss-fuzz/tree/master/projects
