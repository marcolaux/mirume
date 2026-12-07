# FILM-SIM-BAKE — the built-in film simulations' offline arm

How `App/Mirume/Resources/FilmLuts/` is produced (COMPARE-LUT-PLAN C2,
`developbench --bake-film-luts`). Two steps, deliberately separated:

1. **Upstream bake** — spektrafilm's pipeline runs *offline*, on this machine,
   in a scratch venv. **GPLv3 code: nothing of it ships** — not into the app,
   not into this repo. What ships is derived LUT data under spektrafilm's
   license: profiles and derivatives CC BY-SA 4.0; the LUTs under the custom
   "commercial use OK, free share, no resale" license. Attribution must appear
   in Settings/About (citation text at the bottom) and lives in every
   `manifest.json` this repo commits.
2. **The ship bake** — `developbench --bake-film-luts` consumes the bundles
   from step 1 and writes their combined cubes verbatim, digest-named, plus
   `manifest.json` into `--out` (the committed home is
   `App/Mirume/Resources/FilmLuts/`). Artifacts are committed after
   review; helper runs write to a scratch `--out`.

## Why `--input srgb --output srgb`, and why nothing is adapted here

spektrafilm's LUT creator bakes an sRGB-encoded → sRGB-encoded table
(it cannot bake a linear-input cube yet — its scene-linear working spaces
are registered but *silenced as bundle inputs* pending a log-shaper
upstream, `color_spaces.py`). That display-encoded table is exactly what
ships: the develop side converts it to working-linear sRGB in
`LUTCatalog`'s warm bake (fbd5a96), the same `LUTAdapter.bake` path every
imported custom LUT takes — once per digest on the actor, never per frame.
So the plan's "no runtime domain conversion" holds where it matters, no
bundled cube needs a pre-adapted copy or a skip-bake special case, and the
`.cube`'s `# Input domain: displaySRGB` header tells the truth about the
bytes under it. (The plan's parenthetical storing these tables
working-linear predates the warm bake; the shipped display-encoded form is
the design now.)

## Step 1 — upstream bake (offline, scratch)

From a clean clone of spektrafilm (v0.3.x; the machine needs Python 3.13):

```sh
git clone --depth 1 https://github.com/andreavolpato/spektrafilm /tmp/spektrafilm-upstream
python3.13 -m venv /tmp/spektra-venv
/tmp/spektra-venv/bin/pip install /tmp/spektrafilm-upstream
# per stock below, one TOML spec each, into a common bundle root:
cat > /tmp/specs/kodak_portra_400.toml <<'EOF'
film_profile = "kodak_portra_400"
print_profiles = ["kodak_portra_endura"]
input_color_space = "srgb"
output_color_space = "srgb"
resolution = 33
stops_above_midgray = 2.47
EOF
/tmp/spektra-venv/bin/spektrafilm-lut build --from /tmp/specs/kodak_portra_400.toml \
    --out /tmp/film-luts-bundles
```

**`stops_above_midgray = 2.47` is not optional, and it has to come through
the TOML.** Upstream's default for an sRGB input is 4 stops: a linear gain
of 2.88 that puts source white on the film's shoulder and, as the bundle
README itself discloses, lifts mid-grey to 0.52 linear — about 1.5 stops.
That was the first ship (2026-11-08): every stock turned a well-exposed RAW
into an overexposed one (sRGB 0.466 in → 0.76 out on the grey axis). 2.47
stops is the literal headroom of sRGB, gain 0.997, and mid-grey stays where
the photo had it (0.466 → 0.46); the user pushes exposure *before* the LUT
when they want the shoulder. The CLI's `--stops-above-gray` flag is parsed
and then silently dropped in 0.3.4 (`cli.py` reads
`args.stops_above_midgray`, argparse stored `stops_above_gray`), so a flag
on the command line bakes the default. The ship bake refuses any bundle
whose recorded `input_exposure.gain` is not within 1 % of 1.

**Status 2026-11-08:** both steps ran, at the user's request, against
spektrafilm 0.3.4 (the agent's permission classifier refused the clone and
install once; the user's direct ask cleared it). **16 stocks ship**: every
negative film upstream 0.3.4 has, re-baked the same evening at identity
exposure after the user found the first ship overexposed (above). The four
slide films do not ship — see "Slide films" below. The upstream clone and
venv live in the session's scratchpad, not `/tmp`; re-running step 1 means
re-cloning. Every re-bake changes every digest (the table bytes are in it),
so recipes saved against an earlier ship show those slots as "Missing".

**Status 2026-11-09:** step 1 now runs through
`scripts/film-sims/bake_bundles.py` (the darkroom bake below) and **20
stocks ship**: the 16 negatives with a per-stock scan lift ahead of the
film and the scanner's white point set to display white after it (the
screen is the reference, not the print — see "The scanner's white
point"), and
the four slides scanned instead of printed. UltraMax moved from Ultra
Endura to Ektacolor Edge. Every table passed the review script's tone
checks before the ship bake (`review_luts.py`; the saturated stocks keep
an informational skin-chroma flag). The side-car's lift, white point and
scan flag travel into each cube header and the manifest (`shadowLift`,
`whitePoint`, `scanned`).

Two things the first run taught: the display name goes into the cube's
TITLE line and so into its digest, so a rename after shipping orphans every
recipe that references the old digest — `filmDisplayName` spells the box
names that plain capitalisation gets wrong (400H, 100F, UltraMax, Superia
X-Tra) and was fixed *before* anything shipped; and the license's
attribution clause asks for author, canonical URL, the license notice and a
modification note on every copy, so each shipped cube's header carries
those four lines, `SPEKTRAFILM_LICENSE.txt` ships unmodified beside
`manifest.json`, and Settings ▸ General links the project and the license.

`--qa` optionally runs the bundle's own QA suite.

**Second tranche, same day:** the user asked for everything else upstream
has, so the five cine negatives went on `kodak_2383` (their `target_print`
in upstream's profiles) and the two Portra 800 pushes on Portra Endura —
20 stocks in all at that point, every film profile spektrafilm 0.3.4
ships (16 after the slides were pulled). **Name the push variants
yourself:** upstream's automatic bundle name drops the `_push1`/`_push2`
suffix, so without it each push *overwrites the plain Portra 800 bundle*
(it happened; the plain stock was re-baked). In the TOML spec:

```toml
film_profile = "kodak_portra_800_push1"
print_profiles = ["kodak_portra_endura"]
input_color_space = "srgb"
output_color_space = "srgb"
resolution = 33
stops_above_midgray = 2.47
name = "spektrafilm_v034_portra800push1_portraendura_1lut_srgb_srgb"
```

| Film | Print | Note shown in the app (`FilmSimNotes.swift`) |
|---|---|---|
| kodak_vision3_50d, kodak_vision3_250d, kodak_verita_200d | kodak_2383 | daylight cine negative on print film: projected-print look |
| kodak_vision3_200t, kodak_vision3_500t | kodak_2383 | tungsten-balanced: daylight goes cool, warm the white balance first |
| kodak_portra_800_push1, _push2 | kodak_portra_endura | push processing: contrast, saturation, grain |

Notes are the app's words, keyed by the manifest's `film` slug and
localised in the string catalog; the manifest itself stays English.

### Slide films — scanned, not printed

Kodachrome 64, Ektachrome 100, Velvia 100 and Provia 100F are *positive*
stocks (`"type": "positive"` in their profiles). The GUI handles that by
setting `io.scan_film` — the output is the developed film itself, scanned.
The LUT creator has no such switch (`BundleSpec` carries only
`print_profiles`, and a print is required), so it printed the four slides
on paper, and a positive printed on paper is a negative: the first ship's
grey axis ran 0.86 at black in to 0.12 at white in. They were pulled with
the exposure re-bake, and the ship bake refuses a table whose neutral axis
descends. Since 2026-11-09 `bake_bundles.py` bakes them through the
pipeline's scan path (`scan_film = True`, no exposure push, no print
compensation — a slide is viewed as exposed) and they ship again, with the
side-car's `scanFilm` carried into the manifest (`scanned`) and the cube
header. `FilmSimNotes` tells the user they are scans with a short
highlight range.

Not baked: `kodak_2393` as an alternative print film, `kodak_supra_endura`
as an alternative paper, exposure variants (other `stops_above_midgray`
values — a deliberate "+1 stop" variant would be honest only if named so),
and the log-input bakes (V-Log, S-Log3, Apple Log… → Rec.709) that the ship
bake's sRGB-only guard would have to learn first.

### First-tranche stocks and their print pairings

The pipeline models negative → print → scan, and each stock needs a print
paper. Upstream fixes Portra 400 → Portra Endura (its tests' pairing); the
rest follow the paper's era and market:

| Film | Print | Why |
|---|---|---|
| kodak_portra_160 | kodak_portra_endura | the Portra paper line |
| kodak_portra_400 | kodak_portra_endura | upstream's default and tests' pairing |
| kodak_portra_800 | kodak_portra_endura | the Portra paper line |
| kodak_ektar_100 | kodak_endura_premier | professional stock → professional paper |
| kodak_gold_200 | kodak_ektacolor_edge | consumer emulsion → consumer paper of the era |
| kodak_ultramax_400 | kodak_ektacolor_edge | consumer stock → consumer paper. Was kodak_ultra_endura until 2026-11-09: that paper twisted every hue 15° on average and sent dark skin 19° toward magenta; on Ektacolor Edge the film measures like its neighbours |
| kodak_kodachrome_64 | — (scanned) | positive stock, scanned by the bake script (see "Slide films") |
| kodak_ektachrome_100 | — (scanned) | positive stock, scanned |
| fujifilm_velvia_100 | — (scanned) | positive stock, scanned |
| fujifilm_provia_100f | — (scanned) | positive stock, scanned |
| fujifilm_pro_400h | fujifilm_crystal_archive_typeii | Fuji stock → Fuji paper |
| fujifilm_c200 | fujifilm_crystal_archive_typeii | Fuji stock → Fuji paper |
| fujifilm_xtra_400 | fujifilm_crystal_archive_typeii | Fuji stock → Fuji paper |

The Vision3 and Verita cine stocks print on kodak_2383 (table above the
slide section). Leica and Lumix body styles are not spektrafilm stocks;
they arrive through custom LUT import (the plan's camera-sim line).

## The darkroom bake and the shadow question (2026-11-09)

`scripts/film-sims/bake_bundles.py` (run with the scratch venv's python)
replaces the TOML route: it drives the creator's `BundleBuilder` with the
settings its LUT mode forces off although they are constants of the
(film, paper) pair — negative exposure compensation with the print
balanced back to mid-grey, the scanner's white/black stretch, scanning a
positive instead of printing it — and records them in `mirume.json`
beside each bundle. One process per table, as upstream's CLI does; the
builder writes *into* the folder it is given, so each bundle gets its own.

What it cannot fix, measured on the user's P1019862.RW2 through the
engine's own base render (`developbench --lut-probe`, which dumps the
render as linear floats): that picture keeps a quarter of its pixels 5 to
8 stops under mid-grey, and a print cannot show that. Every physical
lever — paper choice, glare, pre-flash, negative at +1 or +2 with the
print compensated — leaves the darkest quarter at a single tone (its
output spread 0.002–0.009 against 0.049 untouched). Only a lower film
development gamma (`density_curve_gamma`, a pull) separates the shadows
again, and it lifts mid-grey with them (gamma 0.65: spread 0.041, mid-grey
0.46 → 0.71; gamma 0.5 at −1 EV: 0.063 and 0.67). The "mushy darks" are
the paper's Dmax shoulder, not a bug and not the negative's toe. A lab
scan looks open in the shadows because the scanner lifts them; the
equivalent here is a shadow lift *before* the LUT stage, or a deliberate
taste curve baked ahead of the film, which upstream by design does not do.

The user chose the scan: `--shadow-knee` / `--shadow-slope` in the bake
script lift the linear scene ahead of the film, per channel in log2 stops
around mid-grey — the tone scale continues below the knee at the given
slope with a half-stop soft join, so mid-grey and everything above the
knee are untouched and highlights still meet the film's shoulder. The
lift wraps the pipeline's `rgb_in` entry only (`LiftedPipeline`), never
the density taps. Measured on the same RAW, knee 1.5 / slope 0.35 returns
the dark quarter's spread to 0.041 (0.049 untouched, 0.002 straight)
with mid-grey at 0.455 and the highlights unchanged; 1.5 / 0.25 overshoots
the untouched shadows slightly (p25 0.095 vs 0.066), 2.0 / 0.35 is a
lighter hand (0.027). The comparison cubes went to
`build/film-sims-proto-lift/`; the strength was then settled per stock by
the review below (`STOCK_LIFT` in the script, the table at the end of the
next section), with 1.5 / 0.35 as the default.

## Reviewing a bake without the app (2026-11-09)

Agents may not look at the user's photos, so until now every verdict on a
table was a number. `scripts/film-sims/review_luts.py` (same venv) makes
a bake reviewable by eye *without* the user's pictures: it applies each
cube exactly as the engine's LUT stage does (encode working-linear into
the table's input domain — sRGB, or V-Gamut + V-Log for `_vlog_` tables —
trilinear sample, clamp) to synthetic targets built from published patch
values, and writes:

- `targets/<cube>.png` — the per-cube proof sheet, base row over LUT
  row: a grey ramp −8…+3 stops in thirds, a continuous ramp (steps and
  reversals show here), the ColorChecker 24 at −2/0/+2 EV, six skin
  tones at −1/0/+1 EV, a 24-hue sweep at three saturations, and the
  metric lines.
- `compare.png` — every cube's ramp, ColorChecker and skin row stacked
  under the base row, for ranking a set at a glance.
- `report.md` / `report.json` — the metrics with WARN/FAIL flags.

The thresholds are in the script's header; they are a first guess at
what the user has said a film sim must do (mid-grey 0.461 ± 0.03, black
no earlier than 6 stops under, ≥ 1.5 L* per stop of shadow separation
over −6…−4, grey axis C* ≤ 10, skin hue within 15°, monotonic tone
scale). Move them when a verdict and the user's eye disagree, and note
it here. Dark-skin chroma is bounded at ×2.0 rather than ×1.5 because
every print stock lifts it by ×1.5–2 at L* 40; that is the paper, not a
flaw.

With `--probe DIR/stem` (the `developbench --lut-probe` dump) the fixture
is measured too — percentiles, clipping, the dark-quarter spread — and
`--render-fixture` writes the photo through each table as a side-by-side
PNG plus a 1:1 crop of its darkest region under `fixture/`. Those files
are of the user's photo: written for the user's review, not opened by an
agent unless the user says so for that session.

What the first run showed (`build/film-sims-review/{shipped,straight,
lift}/`): every shipped table and every straight darkroom table trips
the shadow checks — shadow separation 0.1–0.6 L*/stop, and on the ramp a
single flat dark grey from −8 to about −3.3 stops, which is the "mushy
darks" by another route; the eight lift tables pass except knee 2.0,
whose −8…−5 plateau is flat enough that the 1/3-stop ramp dips by 0.05 L*
(the monotonic check fails on it). Colour in both sets is the same
stock. Two things the sheets showed that the numbers alone did not:
UltraMax 400's black shelf is magenta, and Vision3 250D on 2383 has
teal shadows and cream highlights, which is that pairing's character and
stays under the tint threshold.

The full set at 1.5 / 0.35, on both Debug fixtures (P1019862 and the
darker P1017537): twelve of twenty passed; the eight others were the
steep-curved stocks (C200, Pro 400H, X-Tra, Ektar, Velvia, both pushes,
UltraMax) at 0.8–1.5 L* per stop. Two more rounds settled them:

- A lower slope alone (0.25, 0.20) helped only Pro 400H and Velvia; on
  the steepest four it *lowered* separation, because it compresses the
  deep stops into a narrower lifted range that still lands on the
  paper's toe.
- Starting the lift a half stop higher (knee 1.0, slope 0.25) opens
  them — C200 2.3, X-Tra 2.0, Ektar 1.8, Push 2 2.0 L*/stop — with
  mid-grey within 0.005 of the default. Knee 0.5 moved mid-grey to
  0.47–0.48 and was rejected as a look change.
- UltraMax's twist was the paper: the same film on Ektacolor Edge reads
  6° mean hue shift, dark skin −4°, grey C* 1.8, and passes everything;
  on Portra Endura likewise; Endura Premier crushes it. The pairing
  changed.

| Stock | knee / slope | Stock | knee / slope |
|---|---|---|---|
| Portra 160 / 400 / 800, Gold 200, UltraMax 400 | 1.5 / 0.35 | Pro 400H, Velvia 100 | 1.5 / 0.25 |
| Vision3 50D / 200T / 250D / 500T, Verita 200D | 1.5 / 0.35 | Portra 800 Push 1 | 1.0 / 0.35 |
| Kodachrome 64, Ektachrome 100, Provia 100F (scans) | 1.5 / 0.35 | C200, X-Tra 400, Ektar 100, Portra 800 Push 2 | 1.0 / 0.25 |

What stays flagged on purpose: skin chroma ×1.5–2.0 on X-Tra, Ektar and
the pushes (their saturation), and Ektachrome's light skin at +15°
(borderline, the stock's warmth). The fixture renders of the final set
are under `build/film-sims-review/ship/fixture/` for the user's eyes.

### The scanner's white point (2026-11-09, later the same day)

The user's first look at the lifted set: "highlights are muted across
the board" — white blossoms came out cream-grey beside the original. The
review had the number all along and no threshold for it: white in gave
0.85 out on every stock, prints and scans alike, and the ColorChecker's
white and the +2 EV row sat on light grey. It is the paper's (or the
slide's) white point: spektrafilm's scanner white correction references
paper white, and a diffuse white prints about a stop under that. On
paper the eye adapts; on a screen next to the RAW it reads as muted.

The lab scanner's second job, then: set white from the picture. Two
versions were built the same day; the first is recorded because its
failure is instructive.

1. *A gain above a knee* (the shadow lift's mirror, on luminance): the
   output above +1 stop expanded by the factor that lands white at 0.97.
   White arrived, but the user saw "highlights boosted too much in
   general, peak highlights still muted", and the ramp agreed: 0…+1.3
   stops ran at 22–25 L* per stop (print 20, base 16–20) while +2…white
   stayed at 8 (base 25). Stretching the shoulder in log space keeps
   its shape — most of the stretch lands where the paper still had
   slope, and the flat top stays flat.
2. *A designed curve* (`ScannerWhite`, what ships): the bake runs a grey
   ramp through the lifted pipeline once, so for every output luminance
   it knows the scene stop it came from. Up to `--white-knee` scene
   stops over mid-grey (default 1.0) the paper's curve is kept exactly.
   Above it the paper's shoulder is replaced by L* running from the
   paper's value at the knee to `--white-target` (0.97 → L* 97.4) at
   white, with `1 − (1 − t)^shoulder` easing (`--white-shoulder` 1.2:
   nearly even, a touch of roll-off), joined over a quarter stop. The
   factor is shared by the three channels so a highlight brightens
   without colouring (a per-channel try turned 2383's cream highlights
   yellower, grey C* 5 → 8, and lifted light skin's chroma by a
   quarter). Measured on Portra 400: 0…+1 back at the paper's 20–21,
   +1…+2 at 19–22 (print 10–18), +2…white 12–17 (print 5–7, base
   25–26); mid-grey within 0.005; white 0.97; the fixture's p95
   0.85 → 0.96 with no clipping.

Is the muted top "the nature of those film simulations"? Of the
*print*, yes: spektrafilm models the physical chain, and a print puts
diffuse white a stop under paper white, squeezes the last stop into 5
L*, and has nowhere for anything brighter — on a wall the eye adapts to
paper white, on a screen next to the RAW it does not. **The reference
here is the screen** (the user, 2026-11-09): this is a digital
workflow, printing is a later workflow of its own in another tool, and
the point is the film's look with the digital medium's range. So the
defaults are `--white-target 1.0` and `--white-shoulder 1.0`: white in
reaches display white and the slope above the knee is even to the top.
Portra 400 then runs 20–21 L* per stop from mid-grey to white (print 21
falling to 5; base 16 rising to 26), white 0.998, nothing clipped, the
saturated hue sweep untouched; Vision3 on 2383 reaches 0.98 because its
highlights are deliberately cream. A base-like acceleration toward
white is one knob away (`--white-shoulder 0.85`). What remains of the
film in the highlights is its colour: the lift and the white curve only
move luminance. `review_luts.py` warns below 0.98 on white in → out and
below 15 L* per stop over +2…white. The side-car's `whitePoint`
(target, knee, shoulder) travels into header and manifest like the lift.

### The scanner's black point (2026-11-09, the same principle in the lows)

Asked whether the lows needed the same treatment, the measurement said
yes, mildly: after the input lift the shipped tables kept 60–70 % of the
base's separation over −6…−2 and sat on a floor of L* ~2 (base 0.6) —
no shelf any more, but still the paper's toe shape. `--black-knee`
(default −1.0 scene stops; `--no-black` keeps the toe) is the white
curve's mirror in `ScannerWhite`: the film's curve is kept down to the
knee, below it the digital render's own shadow shape (L* of the linear
scene) scaled to meet the film at the knee, so black is the base's
black at −8; half-stop join; luminance only. The input lift stays —
without it the paper's toe destroys the information before any output
curve could redistribute it.

Two design notes. The film spends more range on −1…0 than the base
(Portra 18.6 vs 13.5 L*/stop — its midtone contrast), so from a lower
level at the knee less is left below it; scaling spreads that evenly
(Portra 84 %, Vision3 87 %, Velvia 82 %, Ektar 74 % of the base over
−6…−2; −2…−1 drops from 11.8 to 9.1, under the base's 10.7 — the one
trade). An offset fading to −8 was tried to keep that band: the film
being darker at the knee, the negative offset pulled −7…−5 down to
black. The knee at −2 would keep the film's dark midtones at the cost
of −3…−6.

The user's rule for the lows: brighter shadows than the RAW are fine
and stock-dependent, but a LUT may never make *more* pixels black than
the render without it. Verified on both fixtures (base 0.035 % of
pixels at luma ≤ 1/255 on P1019862, every test table 0.000 %; the
darkest quarter occupies 18–23 8-bit levels against the base's 18, the
lift-only tables 14–19) and now a FAIL in `review_luts.py`. The review
also reports shadow separation as a share of the base over −6…−2 (≥ 75
%; Ektar at 74 % is the stock's steepness) and the floor at −8 (L* ≤
1.5). The side-car's `blackPoint` travels into header and manifest.

## Step 2 — the ship bake (this repo)

```sh
swift run -c release developbench --bake-film-luts \
    --spektra /tmp/film-luts-bundles \
    --out App/Mirume/Resources/FilmLuts
```

Reads each bundle's `bundle.json` (never filename conventions), refuses
non-1-LUT topologies, non-sRGB color spaces, an `input_exposure.gain` more
than 1 % away from 1, and a table whose neutral axis descends (a printed
positive), and writes the combined cube verbatim — same table, same
resolution, same domain range — as `{digest}.cube` beside `manifest.json`.
The shipped table is display-encoded and the catalog adapts it at warm like
any custom LUT. Re-runs are deterministic: the same bundle produces the
same digest and replaces its own table — but it never removes a table a
previous run wrote, so a re-bake that changes the tables starts from an
empty `--out` (move the old folder aside). The manifest carries name,
digest, resolution, the stock, upstream version, source digest,
`stopsAboveMidgray` and `inputGain`, and the attribution block; the cube
header states the exposure line too.

## Citation text for Settings/About (app-side insertion)

> Film-simulation LUTs derived from spektrafilm by Andrea Volpato — spectral
> simulation of analog photography (github.com/andreavolpato/spektrafilm).
> Profiles and LUTs licensed CC BY-SA 4.0 (spektrafilm's custom license:
> commercial use OK, free share, no resale). Cite per upstream `CITATION.cff`
> (Zenodo DOI pending upstream — v0.3.4's CFF still carries a placeholder).

Inserted 2026-11-08 as the "Film Simulations" row at the foot of Settings ▸
General (`SettingsView.swift`), with links to the project and to the license
file; German alongside in the string catalog.