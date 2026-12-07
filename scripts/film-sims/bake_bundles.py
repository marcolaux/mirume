#!/usr/bin/env python3
"""Mirume film-simulation bake — step 1 of docs/FILM-SIM-BAKE.md.

Drives spektrafilm's LUT creator (GPLv3, installed in an offline scratch
venv; nothing of it ships) with the darkroom settings its own GUI uses and
its command line cannot reach. Run it with the venv's interpreter:

    /path/to/spektra-venv/bin/python scripts/film-sims/bake_bundles.py \
        --out /path/to/bundles [--prototype] [--only kodak_portra_400 ...]

What the creator's LUT mode switches off, and what this script turns back
on where the step is a fixed per-pixel transform (so a 3D LUT can carry it):

* **Negative exposure + print compensation.** The GUI exposes the negative
  by `exposure_compensation_ev` and, with `print_exposure_compensation`,
  prints it back down so mid-grey lands on mid-grey — "expose generously,
  print for the midtones", the lab workflow. LUT mode forces EV 0 and the
  compensation off; its only knob (the input gain) moves both together,
  which is why the first ship was 1.5 stops bright and the second crushed
  the shadows. Both values are constants, so the LUT can hold them.
* **Scanner white/black correction** ("Scan for print" in the GUI): a
  linear stretch that puts paper white at 0.98 and paper black at 0.01,
  with the print exposure re-balanced so mid-grey stays put. It depends on
  the print's own Dmin/Dmax, never on the picture, so it is LUT-safe. Off
  in LUT mode, which is why the straight tables topped out at 0.82.
* **Scan the film for positives.** Slide stocks are viewed as the film,
  not printed; the GUI sets `io.scan_film` for them, the creator cannot,
  and a positive printed on paper is a negative.

What stays off, rightly: auto exposure (measures the frame; a well-exposed
photo through our pipeline is what it would produce), halation's highlight
boost (image-global), grain, diffusion, blur, glare (spatial).

Input: display sRGB (the tables we ship today) or Panasonic V-Log, which
the app's `LUTAdapter` can feed from working-linear, so the film sees the
scene above display white and rolls it off on its shoulder — the closest
analogue of the GUI's own RAW path (rawpy, linear, no auto-bright).
Pinned to spektrafilm 0.3.4; the override reaches into `BundleBuilder`'s
pipeline construction, so a version change needs a look at that method.
"""
from __future__ import annotations

import argparse
import json
import math
import shutil
import subprocess
import sys
from dataclasses import asdict, dataclass, replace
from pathlib import Path

PINNED_VERSION = "0.3.4"

# film slug → (print paper or None for a scanned positive). Pairings per
# docs/FILM-SIM-BAKE.md; a positive still needs *some* print profile for
# the parameter builder, which the scan path then ignores.
STOCKS: dict[str, str | None] = {
    "kodak_portra_160": "kodak_portra_endura",
    "kodak_portra_400": "kodak_portra_endura",
    "kodak_portra_800": "kodak_portra_endura",
    "kodak_portra_800_push1": "kodak_portra_endura",
    "kodak_portra_800_push2": "kodak_portra_endura",
    "kodak_ektar_100": "kodak_endura_premier",
    "kodak_gold_200": "kodak_ektacolor_edge",
    # Ultra Endura twisted it (review 2026-11-09: hues 15° off on average,
    # dark skin −19°, magenta shadows); on Ektacolor Edge, the consumer
    # paper Gold also prints on, the same film measures like its neighbours.
    "kodak_ultramax_400": "kodak_ektacolor_edge",
    "kodak_verita_200d": "kodak_2383",
    "kodak_vision3_50d": "kodak_2383",
    "kodak_vision3_200t": "kodak_2383",
    "kodak_vision3_250d": "kodak_2383",
    "kodak_vision3_500t": "kodak_2383",
    "fujifilm_pro_400h": "fujifilm_crystal_archive_typeii",
    "fujifilm_c200": "fujifilm_crystal_archive_typeii",
    "fujifilm_xtra_400": "fujifilm_crystal_archive_typeii",
    "kodak_kodachrome_64": None,
    "kodak_ektachrome_100": None,
    "fujifilm_velvia_100": None,
    "fujifilm_provia_100f": None,
}
SCAN_PLACEHOLDER_PRINT = "kodak_portra_endura"

# The scan lift each stock ships with — (knee in stops under mid-grey,
# slope below it) — when --shadow-knee/--shadow-slope are not given. Set
# by the 2026-11-09 review (`review_luts.py`, docs/FILM-SIM-BAKE.md): 1.5 /
# 0.35 returns Portra's dark quarter to the untouched render's spread; the
# contrastier stocks needed a firmer hand to keep ≥ 1.5 L* per stop of
# separation over −6…−4 and black no earlier than 6 stops under.
DEFAULT_LIFT = (1.5, 0.35)
STOCK_LIFT: dict[str, tuple[float, float]] = {
    "fujifilm_pro_400h": (1.5, 0.25),
    "fujifilm_velvia_100": (1.5, 0.25),
    "kodak_portra_800_push1": (1.0, 0.35),
    # The steepest curves: a lower slope alone only compresses the deep
    # stops; starting the lift a half stop higher (knee 1.0) opens them
    # while mid-grey stays within 0.005 (knee 0.5 moved it to 0.48).
    "fujifilm_c200": (1.0, 0.25),
    "fujifilm_xtra_400": (1.0, 0.25),
    "kodak_ektar_100": (1.0, 0.25),
    "kodak_portra_800_push2": (1.0, 0.25),
}

PROTOTYPE_STOCKS = ["kodak_portra_400", "kodak_gold_200", "kodak_vision3_250d", "fujifilm_provia_100f"]


@dataclass(frozen=True)
class Darkroom:
    """The settings the creator's LUT mode hides. `ev` is the negative's
    exposure compensation in stops; `compensate` prints it back down;
    `stretch` is the scanner's white/black correction. The rest are the
    model's own contrast levers, for probing: `film_gamma` scales the
    film's density curves (1 is the measured stock), `preflash` is the
    paper's pre-exposure, `glare` the print's viewing flare, and `paper`
    overrides the stock's print pairing."""
    ev: float = 1.0
    compensate: bool = True
    stretch: bool = True
    film_gamma: float = 1.0
    preflash: float = 0.0
    glare: bool = True
    paper: str | None = None
    # The scanner's job (2026-11-09): a print holds about three stops below
    # mid-grey, a RAW render keeps detail five to eight under, and a lab
    # scan lifts those shadows. Applied to the linear scene *before* the
    # film, in stops relative to mid-grey: below `shadow_knee` stops under,
    # the tone scale continues at `shadow_slope` instead of 1 (a soft knee,
    # so nothing kinks). Slope 1 is off. Mid-grey and everything above the
    # knee are untouched, so highlights still meet the film's shoulder.
    shadow_knee: float = 1.5
    shadow_slope: float = 1.0
    # The scanner's white point (2026-11-09, "highlights are muted across
    # the board"): the pipeline's own white correction references *paper*
    # white, and a diffuse white prints a stop under that — every table put
    # white in at ≈0.85 out, which beside the original reads as grey
    # blossoms. A lab scanner sets white from the picture. This does the
    # same on the table's linear output: above `white_knee` stops over
    # mid-grey the tone scale expands (soft knee, the shadow lift's mirror)
    # by exactly the factor that lands white in at `white_target` (display
    # sRGB). 0 switches it off. Mid-grey and everything below the knee are
    # untouched.
    # Screen, not paper (the user, 2026-11-09): this is a digital
    # workflow, printing is its own later workflow, so white in reaches
    # display white and the top stop keeps the separation a digital
    # render has — no paper roll-off above the knee (shoulder 1.0, even).
    white_target: float = 1.0
    white_knee: float = 1.0
    white_shoulder: float = 1.0
    # The black point: scene stops under mid-grey down to which the film's
    # curve is kept; below, the digital render's shadow shape scaled to
    # meet it (ScannerWhite). None switches it off.
    black_knee: float | None = -1.0

    @property
    def tag(self) -> str:
        tag = f"ev{self.ev:+.1f}_pc{int(self.compensate)}_bw{int(self.stretch)}"
        if self.film_gamma != 1.0: tag += f"_fg{self.film_gamma:.2f}"
        if self.preflash: tag += f"_pf{self.preflash:.2f}"
        if not self.glare: tag += "_noglare"
        if self.shadow_slope != 1.0: tag += f"_lift{self.shadow_knee:.1f}k{self.shadow_slope:.2f}s"
        if self.white_target: tag += f"_wt{self.white_target:.2f}k{self.white_knee:.1f}s{self.white_shoulder:.1f}"
        if self.black_knee is not None: tag += f"_bk{self.black_knee:.1f}"
        return tag.replace("+", "p").replace("-", "m")


def lift_shadows(image, knee: float, slope: float):
    """The scan lift on a linear image, per channel, in log2 stops around
    0.18: e' = e + (1 − slope)·softplus(−(e + knee)·k)/k, which is e above
    the knee and −knee + slope·(e + knee) well below it (the softplus is
    ≈ −(e + knee) there, so the term adds back (1 − slope) of the depth
    past the knee), with a smooth join (k = 2, about half a stop wide)."""
    import numpy as np
    if slope == 1.0:
        return image
    x = np.maximum(np.asarray(image, dtype=np.float64), 1e-9)
    e = np.log2(x / 0.18)
    k = 2.0
    bend = np.logaddexp(0.0, -(e + knee) * k) / k   # softplus, stable
    e2 = e + (1.0 - slope) * bend
    return 0.18 * np.exp2(e2)


def _softplus_stops(e, k: float = 2.0):
    import numpy as np
    return np.logaddexp(0.0, e * k) / k


def srgb_decode(v: float) -> float:
    return v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4


def _lstar(y):
    import numpy as np
    y = np.asarray(y, dtype=np.float64)
    f = np.where(y > (6 / 29) ** 3, np.cbrt(y), y / (3 * (6 / 29) ** 2) + 4 / 29)
    return 116 * f - 16


def _y_of_lstar(L):
    import numpy as np
    f = (np.asarray(L, dtype=np.float64) + 16) / 116
    return np.where(f > 6 / 29, f ** 3, 3 * (6 / 29) ** 2 * (f - 4 / 29))


def _luma(x):
    return 0.2126 * x[..., 0] + 0.7152 * x[..., 1] + 0.0722 * x[..., 2]


class ScannerWhite:
    """The scanner's white point as a designed highlight curve. From the
    table's own neutral response (a grey ramp run through the pipeline
    once) it knows which scene stop every output luminance came from.
    Below `knee` scene stops over mid-grey the paper's curve is kept.
    Above it, the paper's shoulder is replaced: L* runs from the paper's
    value at the knee to the target's value at white, with
    `1 − (1 − t)^shoulder` easing (1 = even slope to the top, higher =
    softer roll-off), joined over a quarter stop. The three channels share
    the luminance's factor so highlights brighten without colouring.

    Why a curve and not a gain above a knee (the first version, measured
    2026-11-09): stretching the shoulder in log space boosted +0…+1.3
    stops to 22–25 L*/stop (print 20, base 16–20) and still left the top
    half stop at 8 — "highlights boosted, peaks muted". Keeping the paper
    to the knee and spreading the rest evenly gives the top band the
    separation the base has, and nothing below the knee moves."""

    def __init__(self, pipeline, target_display: float, knee: float, shoulder: float, white_stops: float,
                 black_knee: float | None = None):
        import numpy as np
        self.knee = knee
        self.shoulder = shoulder
        self.white_stops = white_stops
        self.black_knee = black_knee
        e = np.arange(-8.0, white_stops + 1e-9, 1 / 32)
        ramp = 0.18 * np.exp2(e)
        out = np.asarray(pipeline.process(np.stack([ramp, ramp, ramp], axis=-1)[None, ...]))
        y = np.maximum(_luma(out.reshape(-1, 3)), 1e-9)
        # The inverse needs a monotone response; the review script checks
        # that separately, here the cumulative max only guards interp.
        self.y_curve = np.maximum.accumulate(y)
        self.e_curve = e
        L_film = _lstar(y)
        self.L_knee = float(np.interp(knee, e, L_film))
        self.L_white = float(_lstar(srgb_decode(target_display)))
        self.y_white_paper = float(y[-1])
        print(f"    paper: white in → L* {_lstar(y[-1]):.1f}, knee +{knee:.1f} at L* {self.L_knee:.1f}; "
              f"scanner white → L* {self.L_white:.1f}, shoulder {shoulder:.2f}")
        if black_knee is not None:
            # The black point, the white curve's mirror (2026-11-09, the
            # user: screen, not paper, in the lows too). Below the knee the
            # paper's toe — even after the input lift, 60–70 % of the
            # base's separation and a floor at L* ~2 — is replaced by the
            # digital render's own shadow shape (L* of the linear scene,
            # the base being identity), scaled to meet the film at the knee
            # so it reaches the base's black at −8. The film spends more
            # range on −1…0 than the base does (its midtone contrast), so
            # less is left below the knee; scaling spreads that evenly —
            # every band gets the same share of the base's separation. (An
            # offset fading to −8 was tried: the film being darker at the
            # knee, the negative offset pulled −7…−5 down to black.)
            self.black_scale = float(np.interp(black_knee, e, L_film)) / float(_lstar(0.18 * 2 ** black_knee))
            print(f"    black: knee {black_knee:+.1f} at L* {np.interp(black_knee, e, L_film):.1f} "
                  f"(film) vs {_lstar(0.18 * 2 ** black_knee):.1f} (base), base shape × {self.black_scale:.2f}; "
                  f"film floor at −8 L* {L_film[0]:.1f} → {_lstar(0.18 * 2 ** -8) * self.black_scale:.1f}")

    def apply(self, image):
        import numpy as np
        x = np.maximum(np.asarray(image, dtype=np.float64), 1e-9)
        y = np.maximum(_luma(x), 1e-9)
        e = np.interp(y, self.y_curve, self.e_curve)                 # scene stop this luminance came from
        t = np.clip((e - self.knee) / (self.white_stops - self.knee), 0.0, 1.0)
        L_designed = self.L_knee + (self.L_white - self.L_knee) * (1 - (1 - t) ** self.shoulder)
        L_paper = _lstar(y)
        # Quarter-stop smoothstep around the knee between paper and design.
        w = np.clip((e - self.knee + 0.125) / 0.25, 0.0, 1.0)
        w = w * w * (3 - 2 * w)
        L_new = L_paper + w * (L_designed - L_paper)
        if self.black_knee is not None:
            L_black = _lstar(0.18 * np.exp2(e)) * self.black_scale
            # Half-stop smoothstep under the knee between film and design.
            wb = np.clip((self.black_knee + 0.25 - e) / 0.5, 0.0, 1.0)
            wb = wb * wb * (3 - 2 * wb)
            L_new = L_new + wb * (L_black - L_new)
        y_new = np.maximum(_y_of_lstar(L_new), 1e-9)
        return x * (y_new / y)[..., None]


class ScannerPipeline:
    """A spektrafilm pipeline with the scanner's two jobs around it: the
    scene input is shadow-lifted first, the linear output has its white
    point set so white in lands at the target. Only the normal entry
    (`inject` absent or `rgb_in`) is lifted and only the normal exit
    (`collect` absent or `rgb_out`) is expanded; the other taps carry film
    densities, not light."""

    def __init__(self, pipeline, knee: float, slope: float, white_knee: float, white_target: float,
                 white_shoulder: float, white_stops: float, black_knee: float | None = None):
        self._pipeline = pipeline
        self._knee = knee
        self._slope = slope
        self._white_knee = white_knee
        self._white_target = white_target
        self._white_shoulder = white_shoulder
        self._white_stops = white_stops
        self._black_knee = black_knee
        self._white: ScannerWhite | None = None

    def __getattr__(self, name):
        return getattr(self._pipeline, name)

    def _lifted(self, image):
        return lift_shadows(image, self._knee, self._slope)

    def white(self) -> ScannerWhite | None:
        """The white curve, measured once through the lifted pipeline."""
        if self._white is None and self._white_target:
            class Lifted:  # the pipeline as the table sees it: lift, then film
                def __init__(s, outer): s.outer = outer
                def process(s, image): return s.outer._pipeline.process(s.outer._lifted(image))
            self._white = ScannerWhite(Lifted(self), self._white_target, self._white_knee,
                                       self._white_shoulder, self._white_stops, self._black_knee)
        return self._white

    def process(self, image, *args, **kwargs):
        if kwargs.get("inject") in (None, "rgb_in"):
            image = self._lifted(image)
        out = self._pipeline.process(image, *args, **kwargs)
        if kwargs.get("collect") in (None, "rgb_out") and (white := self.white()) is not None:
            out = white.apply(out)
        return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--out", required=True, type=Path, help="bundle root; cubes also copied flat into OUT/cubes")
    parser.add_argument("--only", nargs="*", default=None, help="film slugs to bake (default: all)")
    parser.add_argument("--input", nargs="*", default=["srgb"], choices=["srgb", "vlog"], help="input encodings")
    parser.add_argument("--ev", type=float, default=1.0, help="negative exposure compensation in stops")
    parser.add_argument("--no-compensate", action="store_true", help="do not print the compensation back down")
    parser.add_argument("--no-stretch", action="store_true", help="leave the scanner's white/black correction off")
    parser.add_argument("--resolution", type=int, default=33)
    parser.add_argument("--prototype", action="store_true",
                        help="the comparison set: four stocks × {srgb, vlog} with the darkroom on, plus srgb with only the stretch, plus srgb straight")
    parser.add_argument("--paper", help="print paper slug, overriding the stock's pairing (probing)")
    parser.add_argument("--film-gamma", type=float, default=1.0, help="scale on the film's density curves (probing; 1 = measured)")
    parser.add_argument("--preflash", type=float, default=0.0, help="paper pre-exposure (probing)")
    parser.add_argument("--no-glare", action="store_true", help="switch the print's viewing flare off")
    parser.add_argument("--shadow-knee", type=float, default=None,
                        help="scan lift: stops under mid-grey where it starts (default: the stock's own, STOCK_LIFT)")
    parser.add_argument("--shadow-slope", type=float, default=None,
                        help="scan lift: tone-scale slope below the knee; 1 = off (default: the stock's own)")
    parser.add_argument("--white-target", type=float, default=1.0,
                        help="scanner white: display value white in should reach (0 = off)")
    parser.add_argument("--white-knee", type=float, default=1.0,
                        help="scanner white: scene stops above mid-grey up to which the paper's curve is kept")
    parser.add_argument("--white-shoulder", type=float, default=1.0,
                        help="scanner white: easing power above the knee (1 = even slope to white, higher = softer roll-off)")
    parser.add_argument("--black-knee", type=float, default=-1.0,
                        help="scanner black: scene stops under mid-grey down to which the film's curve is kept")
    parser.add_argument("--no-black", action="store_true", help="scanner black: off (keep the paper's toe)")
    parser.add_argument("--one", nargs=3, metavar=("FILM", "INPUT", "DARKROOM_JSON"),
                        help=argparse.SUPPRESS)  # the per-process worker; the loop below spawns it
    args = parser.parse_args()

    args.out.mkdir(parents=True, exist_ok=True)
    if args.one:
        return bake_one(args)

    if args.prototype:
        darkroom = Darkroom(ev=args.ev, compensate=True, stretch=True)
        plan = []
        for film in (args.only or PROTOTYPE_STOCKS):
            plan.append((film, "srgb", darkroom))
            plan.append((film, "vlog", darkroom))
            plan.append((film, "srgb", Darkroom(ev=0, compensate=False, stretch=True)))
            plan.append((film, "srgb", Darkroom(ev=0, compensate=False, stretch=False)))
    else:
        def room_for(film: str) -> Darkroom:
            knee, slope = STOCK_LIFT.get(film, DEFAULT_LIFT)
            if args.shadow_knee is not None: knee = args.shadow_knee
            if args.shadow_slope is not None: slope = args.shadow_slope
            return Darkroom(ev=args.ev, compensate=not args.no_compensate, stretch=not args.no_stretch,
                            film_gamma=args.film_gamma, preflash=args.preflash, glare=not args.no_glare,
                            paper=args.paper, shadow_knee=knee, shadow_slope=slope,
                            white_target=args.white_target, white_knee=args.white_knee,
                            white_shoulder=args.white_shoulder,
                            black_knee=None if args.no_black else args.black_knee)
        plan = [(film, enc, room_for(film)) for film in (args.only or list(STOCKS)) for enc in args.input]

    # One process per table, as upstream's own CLI does: each bake's numba
    # and spectral-LUT state starts clean and its memory is returned. (A
    # first prototype run did produce one stock's table under another's
    # name; that was the output-path mistake noted in `bake`, not state.)
    for film, enc, room in plan:
        if film not in STOCKS:
            print(f"unknown stock {film}", file=sys.stderr)
            return 2
        command = [sys.executable, "-I", str(Path(__file__).resolve()), "--out", str(args.out),
                   "--resolution", str(args.resolution), "--one", film, enc, json.dumps(asdict(room))]
        result = subprocess.run(command)
        if result.returncode != 0:
            return result.returncode
    print(f"{len(plan)} bundles under {args.out}; flat cubes in {args.out / 'cubes'}")
    return 0


def bake_one(args) -> int:
    """One table in this process (see the loop above for why)."""
    film, input_slug, darkroom_json = args.one
    darkroom = Darkroom(**json.loads(darkroom_json))
    try:
        from importlib.metadata import version as package_version
        from spektrafilm_lut_creator.bundles import BundleSpec
        from spektrafilm_lut_creator.builders import BundleBuilder
        from spektrafilm_lut_creator import color_spaces
    except ImportError as error:
        print(f"spektrafilm is not importable: {error}\nrun this with the scratch venv's python", file=sys.stderr)
        return 2
    version = package_version("spektrafilm")
    if version != PINNED_VERSION:
        print(f"warning: spektrafilm {version}, script pinned to {PINNED_VERSION}; check BundleBuilder._make_pipeline", file=sys.stderr)

    class DarkroomBuilder(BundleBuilder):
        """`_make_pipeline` with the darkroom settings applied *after*
        `digest_params`, which is where LUT mode zeroes them."""

        def __init__(self, spec, darkroom: Darkroom, scan_film: bool):
            super().__init__(spec)
            self.darkroom = darkroom
            self.scan_film = scan_film

        def _make_pipeline(self, spec, in_entry, out_entry, print_stock):
            from spektrafilm.runtime.params_builder import digest_params, init_params
            from spektrafilm.runtime.pipeline import SimulationPipeline

            params = init_params(film_profile=spec.film_profile, print_profile=print_stock)
            params.debug.lut_mode = True
            params.io.input_color_space = in_entry.primaries
            params.io.output_color_space = out_entry.primaries
            params.io.input_cctf_decoding = False
            params.io.output_cctf_encoding = False
            params.io.input_gamut_compress = spec.input_gamut_compress
            params.io.output_gamut_compress = spec.output_gamut_compress
            params = digest_params(params)
            # The darkroom, after LUT mode had its say. Every value here is
            # a constant of the (film, print) pair, never of the picture.
            params.camera.exposure_compensation_ev = self.darkroom.ev
            params.enlarger.print_exposure_compensation = self.darkroom.compensate
            params.scanner.white_correction = self.darkroom.stretch
            params.scanner.black_correction = self.darkroom.stretch
            params.film_render.density_curve_gamma = self.darkroom.film_gamma
            params.enlarger.preflash_exposure = self.darkroom.preflash
            params.print_render.glare.active = self.darkroom.glare
            params.io.scan_film = self.scan_film
            pipeline = SimulationPipeline(params)
            if self.darkroom.shadow_slope != 1.0 or self.darkroom.white_target:
                return ScannerPipeline(pipeline, self.darkroom.shadow_knee, self.darkroom.shadow_slope,
                                       self.darkroom.white_knee, self.darkroom.white_target,
                                       self.darkroom.white_shoulder, spec.stops_above_midgray,
                                       self.darkroom.black_knee)
            return pipeline

    input_names = {"srgb": "sRGB", "vlog": "Panasonic V-Log"}

    def stops_for(input_slug: str) -> float:
        # Identity gain, and a number rather than None so the bundle records
        # it. For sRGB the literal headroom, log2(1/0.18): upstream's
        # "native" for an encoded SDR input is its 4-stop video default
        # (gain 2.88, mid-grey +1.5 stops), not identity. For a log curve
        # the registry's native white is identity already.
        if input_slug == "srgb":
            return round(math.log2(1 / 0.18), 4)
        return round(color_spaces.native_stops_above_midgray(input_names[input_slug]), 4)

    def bake(film: str, input_slug: str, darkroom: Darkroom) -> Path:
        paper = darkroom.paper or STOCKS[film]
        scan = paper is None
        print_profile = SCAN_PLACEHOLDER_PRINT if scan else paper
        if scan and (darkroom.ev != 0 or darkroom.compensate):
            # A slide is exposed right and viewed as is: there is no print
            # to compensate at, so a negative-style push would only brighten
            # it by that many stops (measured: +1 EV put mid-grey at 0.67).
            darkroom = replace(darkroom, ev=0, compensate=False)
        name = f"il_{film}_{'scan' if scan else paper}_{input_slug}_{darkroom.tag}"
        spec = BundleSpec(
            film_profile=film, print_profiles=(print_profile,),
            input_color_space=input_names[input_slug], output_color_space="sRGB",
            name=name, resolution=args.resolution, stops_above_midgray=stops_for(input_slug),
        )
        builder = DarkroomBuilder(spec, darkroom, scan_film=scan)
        bundle = builder.build()
        # `write` writes *into* the directory it is given (only the None
        # default appends the bundle name), and the cube inside is named
        # after film and print alone — so without a folder per bundle the
        # variants of one stock overwrite each other.
        path = builder.write(bundle, args.out / name)
        # Our side-car: what this script changed, for the ship bake and for
        # anyone reproducing the table. The creator's own snapshot does not
        # know these fields.
        (path / "mirume.json").write_text(json.dumps({
            "film": film, "print": None if scan else paper, "scanFilm": scan,
            "input": input_names[input_slug], "negativeEV": darkroom.ev,
            "printCompensation": darkroom.compensate, "scannerStretch": darkroom.stretch,
            "shadowLift": None if darkroom.shadow_slope == 1.0 else {"kneeStops": darkroom.shadow_knee, "slope": darkroom.shadow_slope},
            "whitePoint": None if not darkroom.white_target else {
                "targetDisplay": darkroom.white_target, "kneeStops": darkroom.white_knee, "shoulder": darkroom.white_shoulder},
            "blackPoint": None if darkroom.black_knee is None else {"kneeStops": darkroom.black_knee, "followsBase": True},
            "spektrafilmVersion": version, "script": "scripts/film-sims/bake_bundles.py",
        }, indent=2) + "\n")
        flat = args.out / "cubes"
        flat.mkdir(parents=True, exist_ok=True)
        for cube in path.glob("*.cube"):
            shutil.copy(cube, flat / f"{name}.cube")
        print(f"  {name}")
        return path

    bake(film, input_slug, darkroom)
    return 0


if __name__ == "__main__":
    sys.exit(main())
