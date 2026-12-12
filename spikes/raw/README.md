# RAW spike: LibRaw against Apple's RAW engine

First spike #5 of `docs/rust-research/README.md`, macOS only. How close does
LibRaw, rendering with the camera's own colour matrix, come to Apple's engine
(the one the Swift app uses)? And where it differs, why?

## Files used, and how they were handled

The user asked for the RAW files the Swift debug build's library uses. Seven
of them were reachable on 2026-12-12; the rest were on a card that was not
mounted:

| Format | Camera | Files |
|---|---|---|
| RW2 | Panasonic DC-S9 | 3 |
| DNG | Ricoh GR III | 1 |
| DNG | Ricoh GR IV Monochrome | 2 |
| ARW | Sony ILCE-7M3 | 1 |

Some of the seven live on the NAS, so the NAS rules applied to all of them:
- **Read-only.** The tools only read, and the run sits inside `sandbox-exec` with every file write denied. The single exception is OpenMP's lock file `/private/tmp/__KMP_REGISTERED_LIB_<pid>`, which LibRaw's OpenMP runtime needs to start.
- **In memory only.** Pictures exist only in the processes' memory. The Swift helper hands its render to the Rust tool over a pipe, and nothing is written to disk.
- **Numbers only.** The output carries a running number, the extension, the camera model, the size and the measurements. No name, no path, no image.

Nobody looked at the pictures.

The path list came from the debug library database, read with `sqlite3 -readonly`. It lives only in the session scratchpad and is on the leftovers list.

```sh
brew install libraw                                  # 0.22.3, added for this spike
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release
xcrun swiftc -O apple-ref/main.swift -o ../../build/spike-target/release/apple-ref
sandbox-exec -p '(version 1)(allow default)(deny file-write*)(allow file-write* (regex #"^/private/tmp/__KMP_REGISTERED_LIB_[0-9_]+$"))' \
  ../../build/spike-target/release/raw-compare --list <file with one path per line> [--quality 3|11] [--size 768]
```

## How it compares

- **LibRaw** (`raw-compare/src/shim.cpp`):
  - full resolution;
  - AHD demosaic (DHT as an option);
  - as-shot white balance;
  - the camera matrix (the embedded one for DNG);
  - linear Rec.2020, 16 bit;
  - no auto-brightening;
  - highlights clipped.
- **Apple** (`apple-ref/main.swift`): `CIRAWFilter` at full resolution, as-shot white balance, linear Rec.2020 half float. Off:
  - boost, local tone mapping and gamut mapping;
  - shadow bias and shadow boost;
  - highlight recovery;
  - contrast, detail and sharpening;
  - noise reduction, moiré reduction and despeckle;
  - lens correction.

  That is Apple's engine reduced to decode, demosaic and colour. The rendering the Swift app shows also has Apple's look on top.
- **Matching the two images:**
  1. Both images are cropped to a common aspect and area-averaged to 768 px.
  2. They are aligned: the orientation that fits best, and a shift search of ±8 px.
  3. Exposure is matched (median luminance ratio over the mid-tones).
  4. Both are scaled so Apple's median luminance is 0.18.
- **Measuring:** CIEDE2000 per pixel, leaving out pixels below Y 0.005 or above Y 1.5. The error is split into:
  - lightness (|ΔL\*|) and colour (Δa\*b\*);
  - brightness bands;
  - neutral pixels (white-balance bias);
  - saturated pixels.

## Results (M2 Max, macOS 27.2, 2026-12-12)

> **Correction (later on 2026-12-12): the ΔE numbers below are too high.** This
> spike compared LibRaw's slightly larger picture (LibRaw keeps the sensor
> margins) with Apple's after aspect-cropping and scaling, without cropping the
> margins first. Fine detail was misaligned and counted as colour error. The
> four-engine comparison (`spikes/raw-engines`, worktree
> `/Users/marco/Projects/mirume-rawcmp`, branch `raw-engine-compare`) aligns
> the framing to the full-resolution pixel. LibRaw against Apple's neutral
> decode, measured that way:
> - GR III DNG: 7.88 → **1.48**. The DNG-profile explanation below mostly falls
>   away; profiles are still wanted but not urgent.
> - S9 RW2: 2.58 / 3.09 / 0.96 → **0.95 / 1.19 / 0.82**.
> - Sony A7 III: 0.97 → **0.46**.
> - GR IV Monochrome: 2.9–4.5 → **pixel-identical** at full resolution (grain
>   correlation 1.000, the same clipping and shadow levels).
>
> The owner then chose LibRaw as the decoder (decode only; our own GPU
> pipeline does the rest). The table is kept as the record of this run.

From `build/spike-results/raw/compare-ahd-apple-neutral.txt`. "Stops" is how much LibRaw must be brightened to match Apple.

| # | Format, camera | Apple WB | Stops | ΔE median | ΔE p95 | % > 3 | \|ΔL\*\| | Δa\*b\* | ΔE shadows / mid / highlights | Neutral a\*, b\* bias | LibRaw ms | Apple ms |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | DNG, GR IV Monochrome | — | +0.51 | 4.49 | 24.6 | 60 | 5.74 | 0 | 1.7 / 6.0 / 5.3 | 0, 0 | 704 | 1342 |
| 2 | DNG, GR IV Monochrome | — | +0.50 | 2.90 | 16.4 | 49 | 3.48 | 0 | 1.5 / 3.1 / 4.3 | 0, 0 | 605 | 1145 |
| 3 | RW2, Panasonic S9 | 5161 K | +0.20 | 2.58 | 9.0 | 41 | 1.41 | 1.87 | 2.9 / 2.5 / 4.6 | −0.03, +0.09 | 620 | 1244 |
| 4 | RW2, Panasonic S9 | 4752 K | +0.20 | 3.09 | 11.5 | 52 | 1.78 | 2.67 | 2.3 / 2.8 / 6.1 | −0.18, +0.26 | 709 | 1425 |
| 5 | RW2, Panasonic S9 | 5258 K | −0.09 | **0.96** | 2.3 | 1 | 0.21 | 0.91 | 1.2 / 1.0 / 1.1 | +0.43, +0.17 | 573 | 724 |
| 6 | ARW, Sony A7 III | 3523 K | +0.35 | **0.97** | 3.0 | 5 | 0.15 | 0.79 | 1.2 / 0.8 / 5.1 | −0.01, −0.07 | 439 | 508 |
| 7 | DNG, Ricoh GR III | 5030 K | −0.45 | 7.88 | 25.8 | 90 | 5.53 | 5.37 | 6.2 / 7.6 / 13.3 | +0.17, **+2.68** | 649 | 671 |

**With more of Apple's processing left on.** In the first run, shadow bias, shadow boost, highlight recovery, contrast, detail, sharpening and noise reduction were still on (`compare-ahd-apple-partly-neutral.txt`). Every file then differed by more:
- Sony: 1.14 → 0.97;
- the S9 files: 1.13–3.96 → 0.96–3.09;
- the monochrome files: 7.0–7.4 → 2.9–4.5.

**Demosaic choice.** AHD and DHT give the same numbers to two decimals at this scale (`compare-dht-…`). The demosaic choice matters for detail at 100%, not for colour.

## What it shows

1. **LibRaw's colour can match Apple's.** With the camera matrix, LibRaw lands within ΔE 1 (median) of Apple's decode for the Sony ARW and for one S9 RW2. That is the level where a difference is barely visible side by side. The colour error and the white-balance bias of neutral pixels are both small.
   - The colour temperature of the scene does not decide it: the 3,523 K Sony file matches as well as a 5,258 K S9 file. So LibRaw's single D65 matrix is not the problem for these files.
2. **The remaining differences have concrete causes.** Each is work for our own pipeline, not a reason against LibRaw:
   - **Highlights.** On the S9 files the error is highest above mid-grey ×3 (ΔE 4.6–6.1), while the mid-tones stay at 2.5–2.8. LibRaw clips at the camera's white level; Apple's raw white point and highlight roll-off differ. We need our own highlight reconstruction and a defined clip point.
   - **DNG camera profiles.** The Ricoh GR III DNG is off by ΔE 7.9, with a warm bias (b\* +2.7) and saturated colours off by 15.5. A DNG can carry forward matrices, hue/saturation maps and a look table; Apple applies them and LibRaw uses only the colour matrix. That fits the pattern, but is not proven here. Our pipeline should read and apply the DNG profile (the DCP model), and RAW-to-DNG files from Adobe tools will depend on it.
   - **Monochrome DNG.** LibRaw decodes it as one channel. The tone still differs (|ΔL\*| 3.5–5.7, half a stop of exposure), most likely a linearisation or profile tone curve that Apple applies. Needs a closer look.
   - **Baseline exposure.** Apple renders 0.2–0.5 stops brighter than LibRaw on most files (DNG `BaselineExposure`, and Apple's own value for RW2). A rewrite has to choose its own default exposure on purpose.
3. **Speed is not a reason to keep Apple's engine.** LibRaw (CPU, OpenMP) takes 0.44–0.71 s for a full 24–26 MP render. Apple's engine takes 0.51–1.43 s to open and render at full resolution on the GPU. Neither is interactive. The app shows the embedded preview first, as the Swift app does, and a GPU demosaic would be our own work in either case.

## Not covered

- **Our own look.** This compares decodes, not finished renderings. Matching what users see in the Swift app also needs Apple's tone and boost (or a fitted equivalent), which is report 04's plan: fit a per-camera look to the embedded JPEG.
- **A larger and wider set.** Seven files from three makers is a small sample. The card in the debug library holds 749 more S9 RW2 files; a rerun with it mounted would give a real distribution. Canon, Nikon and Fujifilm (X-Trans) files were not in the set.
- **Detail at 100%.** Demosaic artefacts, noise, sharpening and moiré, which need a look at the pixels. Under the confidentiality rule that needs either files the user approves for viewing, or a metric (e.g. false-colour energy at edges) that can be computed without looking.
- **Lens corrections.** They were off on both sides; RW2 files carry distortion data that a real pipeline must apply.
- **rawler**, the pure-Rust fallback from report 04.
- **Windows and Linux.**
