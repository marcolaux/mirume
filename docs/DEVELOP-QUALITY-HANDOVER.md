# Develop quality: handover (2026-12-16)

What the develop-quality round of 2026-12-16 found and changed, and what is
left. The aim the owner set: a RAW pipeline that holds its own against
Lightroom and Capture One. That means quality, not parity with the v0.1.4
engine; standards before our own designs; no GPL code. Technical detail lives
in [`RUST-ARCHITECTURE.md`](RUST-ARCHITECTURE.md) (the develop and RAW
bullets). The quality harness is described in
[`tools/quality/README.md`](../tools/quality/README.md). This file holds the
findings, the numbers behind them and the open questions.

## What was done

| Commit | What |
|---|---|
| `2241314` | Quality harness (`tools/quality`, `mirume-quality`): 55 scenarios, both engines, verdicts per module in OKLab. Per-channel highlight reconstruction. Full-size TIFF/PNG/WebP stills. Contrast/Brightness keep black and white in place. Default colour NR and capture sharpening for RAWs. Structure and Clarity fine bands. |
| `a7fa63e` | The DNG SDK's default tone curve as the base curve. Luminance NR relative to the picture's own measured noise, which allows a RAW default. Dehaze works at display brightness. `mirume-quality linear`. |
| `ba18129` | Colour NR rebuilt: scene-linear, band by band, against measured colour noise. A DNG's `ProfileToneCurve` (and `BaselineExposureOffset`) used in place of the default curve. |
| `66715e0` | No default NR on a monochrome sensor's RAW (owner's decision). "Monochrome" is read from the picture's data (sensor layout or pixels), not from the camera's name. |
| `aa909bf` | The morning's UI work, committed: single files added in place, Lucide context menus, wider slider tracks, full-width curves. |
| `8026eab` | Lens correction, straighten and keystone read the picture bicubic instead of bilinear. |
| `bfb9122` | Lens correction for Sony and Panasonic RAWs from the camera's own tags. |
| `7eb2075` | **Release v0.2.0**, the first Rust release. |
| `94dcefa` | Sony RAWs (not DNGs) start 0.25 EV brighter (owner's decision). |
| `4bc5a22` | Website: says Mirume is Rust, gives cargo build steps, describes lens correction as it is now (EN + DE). |
| `fdfa207` | **Release v0.2.1**. |

On the eight example pictures, the harness's "Rust worse than v0.1.4" count
went from 150 (before the colour NR rebuild) to 135 after it, 133 after the
monochrome change and 128 after the lens work. "Better" went from 233 to 237
over that last step. With the Sony baseline the counts are 132 worse and
238 better (see below).

## Findings

### Sony and Panasonic write their lens correction into the RAW

Format details and formulas are in `RUST-ARCHITECTURE.md` ("Sony and
Panasonic RAWs carry the same correction …"). The code is in
`crates/raw/src/vendor_lens.rs`. The model is fitted into the engine's
existing DNG `WarpRectilinear` form, so every path that corrects a DNG now
corrects these files too.

How close the correction comes to the cameras' own JPEGs, measured through
the engine at full size (pixels at the picture's full size):

| Camera / lens | Median left over | Uncorrected |
|---|---|---|
| Lumix S9 (3 pictures, companion JPEGs) | 0.04–0.06 px | — |
| Full-frame Sony + FE 50 mm F2.5 (3, embedded previews) | 0.04 px | 0.67 px |
| Panasonic GX80 / LX100 (public) | 0.07 / 0.17 px | 11 / 17 px |
| Sony RX100 III / α7C in 4:3 crop (public) | 0.27 / 0.18 px | 19 px / — |
| Sony α5100 + 16–50 at 18 mm (public) | 0.28 px, but 5–9 px at the far left/right | ~100 px correction |

- **α5100 outlier:** within 0.5 px out to 0.6 of the half diagonal. Beyond
  that the camera's JPEG corrects more than its tag says. Several readings
  were tried: a different knot spacing, the radius taken in the source, the
  fill scale inside the argument. None fitted the whole curve, so the tag is
  applied as written.
- **Sony vignetting (`0x7032`) is not applied.** The formula published for it
  gives about 1.0–1.13 stops at the corner. Fitted against the JPEGs, the
  cameras applied only 0.05–0.35 of that, differently per body. Until a
  reading is found that matches, applying it would make pictures worse.
- **Panasonic lateral colour (`0x011B`) is not applied.** Its layout is
  unknown.
- **Lateral colour, Sony:** on the α7C, red against green went from
  6·10⁻⁴ of the radius to 1·10⁻⁴ or less. On the α5100 the remaining
  fringing roughly halved: red about 2·10⁻⁴, blue 0.4–4.6·10⁻⁴ (centre
  highest).
- **What misled the measurement** (for whoever repeats it):
  - Sony's embedded preview is 1616×1080 from a 3:2 frame. It is stretched
    vertically by about 0.24 %, so the fit needs an anisotropy term.
  - Lateral colour measured on fine detail reads close to zero, because
    demosaicing copies fine detail from green. Measure it on coarse detail.
  - A sign error in my own displacement script once made a 0.3 % correction
    look like 8 %. Check a script on an uncorrected-vs-uncorrected pair
    first: it must read zero.
- **Other makers** (Canon, Nikon, Fuji, Olympus): not researched. Their RAWs
  stay uncorrected unless they are DNGs.
- **Effect on existing edits:** crops, masks and brush strokes made in the
  Rust app on Sony or Panasonic RAWs now sit on the corrected picture, so
  they shift by the lens's distortion. That is negligible for a 50 mm and
  noticeable near the edges with a wide zoom.

### Bilinear reading cost a corrected picture its sharpness

Before `8026eab`, the lens and geometry passes read the picture bilinearly.
On three lens-corrected pictures that cost up to 14 % of edge sharpness at
100 % and 20–30 % of fine detail. Bicubic (Keys, a = −0.5) keeps 96–99 % and
about 90 %.

It is kept within the range of the four nearest texels, because in
scene-linear light an unlimited cubic goes below zero beside highlights. On
three real frames that limit cost under 0.7 % of fine detail. A point on a
texel's centre is returned as it is, so turns and whole-pixel crops stay
exact. Test: `a_warp_keeps_fine_detail_never_overshoots_and_leaves_a_plain_turn_exact`.

### The default look against the cameras' own JPEGs

Method: the harness's `neutral` render, compared with the companion JPEG or
the largest embedded preview. Brightness is the median of a smoothed
luminance ratio per tone band. Colour is mean OKLab chroma. Sharpness is
edge steepness against a 1.5 px blur of the crop itself, so the tone curve
cancels out.

- **Colour:** close to the cameras.
  - On the owner's cameras: 0.97–1.24× the camera JPEG, mostly 1.0–1.1.
  - Exception: one S9 picture at 0.53, against a JPEG unusually saturated
    for the scene.
  - The v0.1.4 (Apple) render is 6–53 % more saturated than the cameras.
  - **Left as it is.**
- **Sharpness:** mixed, so not changed.
  - Ricoh and Canon: at or above the camera's JPEG.
  - Lumix S9: about 10 % below.
  - Sony: no full-size camera JPEG to compare with; about 0.6× the v0.1.4
    render's edge contrast.
  - A higher fixed `RAW_CAPTURE_SHARPENING` would over-sharpen Ricoh and
    Canon. **The real fix is capture sharpening that adapts to each
    picture's blur** (open item below).
- **Brightness (midtones, camera brighter than ours by):**

  | Maker | Before | After `94dcefa` |
  |---|---|---|
  | Sony (6 pictures, 4 bodies) | +0.17…+0.34 EV | −0.14…+0.02 EV |
  | Panasonic (4 own + GX80; LX100 +0.85) | −0.25…+0.32 EV | unchanged |
  | Ricoh GR III / GR IV Monochrome DNGs (6) | +0.05…+0.38 EV | unchanged |
  | Canon 5D Mark II (2) | +0.04, +0.46 EV | unchanged |

  The owner decided on +0.25 EV for Sony (`worker::SONY_BASELINE_EXPOSURE_EV`).
  It stands in for the `BaselineExposure` a DNG carries for its camera, and
  DNGs get nothing. Sony highlights are now within ±0.12 EV of the camera.
  Sony shadows are 0.3–0.65 EV brighter than the camera's, which crush them
  more. In the harness (one Sony picture, `_DSC5821.ARW`) this gave five
  new "worse" verdicts against v0.1.4, each 1.2–1.7×: Highlights 100
  recovers less (more of the picture now starts near white), Shadows 50
  opens less (the shadows start brighter), and Sharpening 400 amplifies
  noise more (brighter noise). Two "better" verdicts were added and one
  "worse" went away. The verdicts measure a tool's effect against each
  engine's own neutral render, so a brighter start changes them without
  the tools changing; the camera comparison above is the reference for
  brightness. Ricoh and Canon were not changed: the Ricoh DNGs carry their own
  baseline, and two Canon pictures that disagree are too little evidence.

### Monochrome

- A RAW's sensor layout says whether it is monochrome. For a finished
  picture, its pixels do (`DecodedImage::is_monochrome`, tolerance 2 of 255,
  about 1 ms for a 7 MP preview).
- The camera's name is only a hint until that answer arrives.
- An embedded preview is never asked: cameras render colour RAWs in black
  and white.
- **Not stored in the library.** Only the Inspector asks, and the viewer
  answers within the decode. A column would only pay off with a "monochrome"
  filter or smart album. It also needs a Core change and a migration, and
  existing files stay "unknown" until viewed or rescanned. Build it when that
  filter is wanted.

### The preview-based export path is dead code

`workspace.rs::run_export_job` (with `Action::RunExport` in `main.rs`)
renders a RAW from its embedded preview. It cannot be reached:
`open_export_sheet` opens only the multi-export sheet, and
`export_sheet.open` is set only in a UI test. The live export
(`wave3_actions.rs`, `ExportSource::LazyRaw` → `PreparedSource::from_raw_frame`)
is correct. Removing the dead path is a clean-up, not a fix.

### Windows/Linux release CI stops on Linux: names with combined accents

The first `release.yml` run (for v0.2.0, run `49899962216`) failed in
**Verify**, so nothing was staged or published. Five tests in
`crates/cli/tests/read_only.rs` failed on Ubuntu: 7 files' metadata read
instead of 8, and one file counted unreadable.

Cause, from the code (not yet confirmed on Linux):

- The fixture names one file `A\u{0308}pfel.heic`: Ä written as A plus a
  combining mark (NFD).
- Pass A stores relative paths NFC-normalised (`pass_a.rs`, `.nfc()`).
- On macOS the file system treats both spellings as the same name. On Linux
  they are different names, so Pass B cannot open the file by its stored
  path.

The fix belongs to M8: keep the on-disk name for opening, the NFC name for
the library key. Until then, `release.yml` will not get past Verify. The
"build only" Windows/Linux jobs in `rust.yml` pass (they do not run the
tests).

### A shared build cache can make correct code fail to compile

Running `cargo clippy` on a `git archive` copy of a commit with the shared
`build/target` replaced the main tree's check artefacts with the copy's older
ones. The next clippy in the main tree then reported missing methods that the
sources clearly had.

- Give a verification copy its own `CARGO_TARGET_DIR`.
- If impossible "missing method/field" errors appear, `touch` the `lib.rs` of
  the crates that differ and rebuild, before looking for lost code.

## Releases

- **v0.2.0** (build 10) and **v0.2.1** (build 11), macOS only, published
  with `scripts/package-dmg.sh` and `gh release create` as in
  [`RELEASING.md`](RELEASING.md).
- For each release, checked after publishing:
  - the Sparkle feed at `releases/latest/download/appcast.xml` serves the new
    build;
  - the DMG downloaded from GitHub matches the notarized one byte for byte;
  - the release binary starts (`--memory --bench startup`: 381 ms and 327 ms
    to the first frame).
- **Notarization needs credentials in the environment.** This checkout has
  no `.env`, and `package-dmg.sh` **silently skips notarization** without
  one. Both releases loaded `APPLE_API_KEY*` from the Swift checkout's
  `.env` for the packaging command only. A git-ignored `.env` here would
  remove that step.
- v0.2.0 also pushed the Rust code to GitHub `main` for the first time (a
  fast-forward from the Swift v0.1.4 commit), after a scan of the pushed
  commits for keys, tokens and sample media.
- The website deploys on every push to `main` that touches `website/`.
- The app declares `LSMinimumSystemVersion` 14.0 (`bundle-mac.sh`). It has
  only been run on macOS 27, so the website and README still say 27.0+.

## Open, in order

1. **Linux NFD path fix** (above). It blocks the Windows/Linux release CI.
2. **Capture sharpening that adapts to the picture**: estimate each
   picture's blur (or the lens/sensor's) and sharpen to it, in place of the
   fixed `RAW_CAPTURE_SHARPENING`. The S9 and Sony renders are the ones that
   need it.
3. **README:** its build section still describes the `rust-rewrite` branch
   and old test counts.
4. **Sony shadows:** 0.3–0.65 EV brighter than the cameras after the
   baseline. Possibly fine, since cameras crush shadows. Judge on real
   pictures before touching the curve.
5. **Lens corrections for other makers:** research first. Fuji and Olympus
   are said to embed theirs; Canon and Nikon mostly rely on profiles
   elsewhere.
6. **Monochrome in the library:** when a filter or smart album is wanted.
7. **Sony vignetting:** only if a reading of `0x7032` is found that matches
   what the cameras apply.
8. **Remove the dead preview-based export path.**

## Test pictures

- `examples/` holds the owner's pictures (git-ignored).
- `examples/online/` holds nine CC0 samples from raw.pixls.us, listed with
  archive ids in `tools/quality/README.md`. Five were added today for the
  lens work.
- The one-off measurement scripts (lens fit, camera-JPEG comparison,
  brightness per tone band) lived in the session scratchpad and are on the
  leftovers list. The method is described above. `mirume-quality probe`
  prints a file's lens model (`lensWarp`) and baseline exposure.
