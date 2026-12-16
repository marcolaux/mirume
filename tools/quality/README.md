# Develop quality review

Compares what the edit tools *achieve* in the two engines: the Swift engine of
the v0.1.4 Mac app (`Sources/MirumeDevelop`, frozen) and the Rust engine
(`crates/raw`, `crates/develop`). Every tool is tried on real pictures with
both, measured, and laid side by side in a report.

**This is not a parity test.** The engines read a RAW with different libraries
and their sliders are scaled differently, so the same slider value is allowed
to give a different picture. Nothing here subtracts one engine's pixels from
the other's. What is compared is quality and reach: can the tool recover the
highlight, how much detail comes back, does it drag the midtones along, does it
leave halos, noise or a colour cast.

## Run it

```sh
tools/quality/quality.py run                      # every picture in examples/, every tool
tools/quality/quality.py run --images examples/P1019861.RW2 --modules highlights,shadows
tools/quality/quality.py rerun build/quality/runs/<run>     # Rust half again, same crops
tools/quality/quality.py report build/quality/runs/<run>    # measure and write the report again
```

`run` builds both renderers first (`--no-build` to skip), writes into
`build/quality/runs/<time>` (`--out` to choose) and prints a scorecard. Open
`report.html` in the run folder for the pictures: each scenario shows Swift and
Rust side by side, overview plus three 100 % crops (highlights, shadows,
detail); a click on a pair flips between the two in place.

The Swift engine never changes, so after a change to the Rust engine `rerun`
is all that is needed: it renders the Rust half of an existing run again
(about a second per scenario) and measures.

Needs Python 3 with numpy, scipy and Pillow, the Rust toolchain and Xcode's
Swift. The Swift half runs on macOS only.

Only pictures you pass (default `examples/`) are opened, read-only. Never point
it at the NAS or a library folder: the report contains the pictures.

### More test pictures

`examples/` is not searched below its top level, so a second set can sit in a
subfolder and be run on its own (`--images examples/online`). The set used on
2026-12-16 for noise and DNG profile work is four public-domain (CC0) samples
from <https://raw.pixls.us>, each checked against the archive's SHA-256:

| File (as saved) | Archive entry | Why |
|---|---|---|
| `sigma-fp-iso3200.DNG` | Sigma fp, 14bit (3:2), id 7273 | ISO 3200; `ProfileToneCurve` (128 points), `BaselineExposure` +1, `NoiseProfile`, `ProfileHueSatMap` |
| `dji-osmo-action.DNG` | DJI Osmo Action, id 3214 | `ProfileToneCurve` (32 points). The Swift engine cannot open it: run it with `--engines rust` |
| `iphone12pro-proraw.DNG` | Apple iPhone 12 Pro, id 4264 | Linear DNG with `ProfileToneCurve` and `ProfileGainTableMap` |
| `huawei-p9-iso1239.DNG` | Huawei EVA-AL00, id 1822 | Phone sensor at ISO 1239: heavy colour noise |

Five more, also CC0 from the same archive, were added for the lens correction
Sony and Panasonic write into their RAWs (`crates/raw/src/vendor_lens.rs`). Each
carries the camera's own JPEG as a preview, which is what the correction was
measured against:

| File (as saved) | Archive entry | Why |
|---|---|---|
| `sony-a5100-16-50.ARW` | Sony ILCE-5100, id 2191 | APS-C kit zoom at its wide end: 9 % barrel distortion, 11 knots, lateral colour |
| `sony-rx100m3.ARW` | Sony DSC-RX100M3, id 2156 | 1-inch compact, strong distortion, 5496×3672 frame |
| `sony-a7c-24-105.ARW` | Sony ILCE-7C, id 4144 | Full frame shot as a 4:3 crop; clear lateral colour |
| `panasonic-gx80.RW2` | Panasonic DMC-GX80, id 1569 | Micro Four Thirds, cubic distortion term only |
| `panasonic-lx100.RW2` | Panasonic DMC-LX100, id 1136 | Compact's wide end: 19 % in the cubic term |

`mirume-quality probe <raw>` prints the model a file gives as `lensWarp` (one
radial polynomial, or three for red, green and blue).

The archive's list is `https://raw.pixls.us/json/getrepository.php?set=all`;
its EXIF listings name the DNG tags a file carries. Most of its samples are at
base ISO, so it is a source of formats and profiles more than of noise.

## The parts

| Part | What it does |
|---|---|
| `scenarios.json` | The suite: one entry per trial, a tool at a setting, as a partial `EditRecipe`. Add a scenario here; nothing else needs to know. |
| `swiftref/` | A small Swift package that depends on the repo's `MirumeDevelop` and renders a job with the frozen engine. Kept out of the root package so the frozen tree is not touched. |
| `crates/cli/src/bin/mirume-quality.rs` | The Rust renderer (`render`), the suite normaliser (`suite`) and two diagnostics (`probe`, `linear`). Decodes the way the app's export does: sandboxed LibRaw worker for unpacking, our own demosaic and develop. |
| `quality.py` | Drives both, picks the crops, measures, judges, writes the report. |

Both renderers take the same job file and write the same thing: each scenario
as 16-bit sRGB (`.u16`, raw RGB rows) at overview size and as 100 % crops, plus
`index.json`. The crops are chosen once per picture from the unedited render
(brightest textured area, darkest textured area, most detail) and are the same
sensor region for both engines.

`mirume-quality probe <raw> [cx cy [size]]` prints what the RAW stage knows
about a spot (sensor ceilings, what clipped, the surrounding colour, the
reconstruction's result) and about the file (`baselineExposureEv`, and
`profileToneCurvePoints`: how many points of a DNG profile's own tone curve
will be used, 0 for the default curve); on a TIFF/PNG/JPEG it prints how the still decodes
(size, bit depth, colour profile handling, bytes read, time).

`mirume-quality linear <raw> <out.f32> [cx cy [size]]` writes a crop of the
decoded picture before any develop (demosaiced, white-balanced, scene-linear;
no curve, noise reduction or sharpening) as raw `f32` RGB rows. It is there to
judge the demosaic on its own against another one: on 2026-12-16 ours measured
level with LibRaw's AHD and AAHD and just under its DHT in edge sharpness, with
less noise, on four of the example RAWs. Where a render is softer than the
Swift engine's, that is the system decoder's stronger sharpening and not lost
resolution.

## What is measured

All measurements are taken in OKLab on the sRGB output. A tool's effect is
always measured against the *same engine's* unedited render, never across
engines. Tonal zones are ranks, not levels: the darkest tenth, the middle
(35–65 %) and the brightest tenth of that engine's unedited picture. The two
tone curves differ, so equal levels would be different parts of the scene;
equal ranks are nearly the same parts.

| Number | Meaning | Better |
|---|---|---|
| `abs.blown`, `abs.clip_lo` | Share of the picture at white in all channels / at black | lower |
| `abs.clip_hi` | Share with any channel at its limit | lower |
| `fx.dL_sh/mid/hl` | How far the tool moved each zone (lightness) | – |
| `fx.selectivity` | Midtone movement per unit of movement in the zone the tool is for. A Highlights slider that darkens the whole picture scores high | lower |
| `fx.detail_gain_hl/sh` | Fine contrast in the zone after ÷ before. Above 1: the tool brought detail out | higher |
| `fx.range_hl` | Tonal range left inside the highlights (5th–95th percentile) | higher |
| `fx.tone_order` | Rank correlation of lightness before and after: do brighter things stay brighter? A blown area pulled below its surroundings lowers it | higher |
| `fx.halo` | In areas the unedited picture holds flat: how much more the tool's change bends near strong edges than away from them | lower |
| `fx.hue_drift` | Mean hue change in degrees, weighted by chroma | lower |
| `fx.grey_clip` | Share that was white, is now darker and is featureless | lower |
| `crop.<crop>.plateau_jump` | Colour difference between a blown-out patch and the ring around it: a grey disc in an orange glow scores high | lower |
| `crop.<crop>.plateau_edge` | Hardness of that patch's outline | lower |
| `crop.<crop>.acutance` | Mean gradient of the strongest 5 % of edges at 100 % | higher |
| `crop.<crop>.noise`, `.chroma_noise` | Robust sigma of the fine residue in the flattest 30 % of the crop | lower |
| `cropfx.<crop>.noise_gain`, `.acutance_gain` | The same after ÷ before | by tool |
| `cropfx.<crop>.overshoot` | Lightness beyond the local range the unedited crop had: sharpening halos | lower |

## Verdicts

`RULES` in `quality.py` lists, per module, the numbers that decide and which
way is better. Rust is **worse** on a number when it is on the wrong side of
Swift by more than the rule's tolerance (relative and absolute, both must be
exceeded), **better** on the right side, otherwise **similar**. The scorecard
counts those; "largest gaps" and "largest leads" rank them by how many
tolerances they are apart.

A verdict is a pointer to look, not a judgement. The numbers reward some
things that are matters of taste (a noisier render with more fine detail can
score "worse" on noise and "better" on sharpness for the same reason), and a
tool that does nothing scores perfectly on halos. Read the pictures.

`metrics.json` has every number for every scenario, engine and view;
`summary.json` the scorecard and both ranked lists.

## Adding a scenario or a rule

A scenario is `{ "id", "module", "label", "recipe" }` with a partial recipe in
the app's own JSON (`"highDynamicRange": {"highlights": 100}`). `mirume-quality
suite` fills in the rest and rejects a recipe that changes nothing, so a typo
in a field name is caught rather than silently measured. The `base` module is
the RAW decode's own settings and is skipped for finished stills.

A module without an entry in `RULES` is rendered and measured but not judged.
