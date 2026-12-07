#!/usr/bin/env python3
"""Review baked film-simulation cubes without the app.

For every `.cube` given, this script does what the engine's LUT stage does
(encode a working-linear sample into the table's input domain, sample the
table trilinearly, treat the answer as display values) and then judges the
result two ways:

1. **Numbers** — a metric sheet with WARN/FAIL thresholds that spell out what
   the user has asked of a film sim so far: mid-grey stays put, blacks do not
   crush early, shadows keep separation, the grey axis stays near neutral,
   skin hues stay skin, the tone scale is monotonic and smooth.
2. **Proof sheets on synthetic targets** — PNGs of a grey ramp, a continuous
   gradient, the ColorChecker 24 at −2/0/+2 EV, six skin tones at −1/0/+1 EV
   and a hue sweep, each as "base over LUT" rows. These are generated here from
   published patch values, not from anyone's photo, so an agent may open them.

Optionally (`--probe STEM`, the `.f32`/`.json` pair that `developbench
--lut-probe` writes) it also measures the fixture — luminance percentiles,
clipping, the dark-quarter spread — and with `--render-fixture` writes the
fixture rendered through each table as a side-by-side PNG plus a 1:1 crop of
its darkest region. Those renders are of the user's photo: written for the
user's review, not opened by an agent without the user's say-so.

Usage (the spektrafilm venv has numpy, Pillow and scipy):

    venv/bin/python -I scripts/film-sims/review_luts.py \\
        --out build/film-sims-review [--probe DIR/P1019862] [--render-fixture] \\
        [--domain auto|srgb|vlog] cube-or-directory ...

Outputs under --out: `report.md` (one row per cube, flags), `report.json`,
`compare.png` (every cube's grey ramp + ColorChecker + skin row in one sheet
under a base row), `targets/<cube>.png` (the full per-cube sheet), and with
`--render-fixture` `fixture/<cube>.png` and `fixture/<cube>-dark.png`.

Thresholds (identity values in brackets, measured on the same targets):
  mid-grey out          0.461 ± 0.03                         [0.461]
  white in → out        ≥ 0.98 (screen white, not paper)     [1.0]
  stops to black        ≥ 6 stops under mid-grey (L* < 1)    [8]
  shadow separation     ≥ 1.5 L* per stop, −6…−4             [3.7]
  shadows vs base       ≥ 75 % of the base's L* over −6…−2   [100 %]
  black floor           L* ≤ 1.5 at −8 stops                 [0.6]
  fixture near-black    pixels with luma ≤ 1/255 never more than the base's (FAIL)
  highlight separation  ≥ 1.5 L* per stop, +1…+2.5           [22]
  peak separation       ≥ 15 L* per stop, +2…white           [26]
  grey-axis tint        max C*ab ≤ 10 over −5…+2             [0]
  skin hue shift        |Δh| ≤ 15° on dark and light skin    [0]
  skin chroma ratio     dark 0.6…2.0, light 0.6…1.5          [1]
  ColorChecker twist    mean |Δh| ≤ 12°                      [0]
  monotonic grey axis   L* never decreases over −8…+3        [holds]
  table sanity          no NaN, every value within 0…1, grey axis not inverted

The thresholds are a first guess at "would the user say this looks right";
move them when a verdict and the user's eye disagree, and say so in
docs/FILM-SIM-BAKE.md.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

# --------------------------------------------------------------------------
# Colour maths — the same conventions as Sources/MirumeMedia/Log.

MID_GREY = 0.18
D65 = (0.3127, 0.3290)
REC709_PRIMARIES = ((0.64, 0.33), (0.30, 0.60), (0.15, 0.06))
VGAMUT_PRIMARIES = ((0.730, 0.280), (0.165, 0.840), (0.100, -0.030))


def srgb_encode(x: np.ndarray) -> np.ndarray:
    x = np.clip(x, 0.0, 1.0)
    return np.where(x <= 0.0031308, 12.92 * x, 1.055 * np.power(x, 1 / 2.4) - 0.055)


def srgb_decode(v: np.ndarray) -> np.ndarray:
    v = np.clip(np.asarray(v, dtype=np.float64), 0.0, 1.0)
    return np.where(v <= 0.04045, v / 12.92, np.power((v + 0.055) / 1.055, 2.4))


def vlog_encode(l: np.ndarray) -> np.ndarray:
    # Panasonic V-Log (2014): cut 0.01, b 0.00873, c 0.241514, d 0.598206.
    l = np.asarray(l, dtype=np.float64)
    return np.where(l < 0.01, 5.6 * l + 0.125, 0.241514 * np.log10(np.maximum(l, 0.01) + 0.00873) + 0.598206)


def _xyz_of(xy) -> np.ndarray:
    x, y = xy
    return np.array([x / y, 1.0, (1 - x - y) / y])


def to_xyz_matrix(primaries) -> np.ndarray:
    p = np.stack([_xyz_of(c) for c in primaries], axis=1)
    scale = np.linalg.solve(p, _xyz_of(D65))
    return p @ np.diag(scale)


REC709_TO_VGAMUT = np.linalg.inv(to_xyz_matrix(VGAMUT_PRIMARIES)) @ to_xyz_matrix(REC709_PRIMARIES)
REC709_TO_XYZ = to_xyz_matrix(REC709_PRIMARIES)


def lab_from_display(rgb: np.ndarray) -> np.ndarray:
    """Display-encoded sRGB (…,3) → CIELAB (D65)."""
    lin = srgb_decode(rgb)
    xyz = lin @ REC709_TO_XYZ.T
    xyz = xyz / _xyz_of(D65)
    f = np.where(xyz > (6 / 29) ** 3, np.cbrt(xyz), xyz / (3 * (6 / 29) ** 2) + 4 / 29)
    L = 116 * f[..., 1] - 16
    a = 500 * (f[..., 0] - f[..., 1])
    b = 200 * (f[..., 1] - f[..., 2])
    return np.stack([L, a, b], axis=-1)


def hue_deg(lab: np.ndarray) -> np.ndarray:
    return np.degrees(np.arctan2(lab[..., 2], lab[..., 1])) % 360


def chroma(lab: np.ndarray) -> np.ndarray:
    return np.hypot(lab[..., 1], lab[..., 2])


def hue_delta(h1: np.ndarray, h0: np.ndarray) -> np.ndarray:
    return (h1 - h0 + 180) % 360 - 180


# --------------------------------------------------------------------------
# Cubes.


@dataclass
class Cube:
    path: Path
    title: str
    size: int
    dmin: np.ndarray
    dmax: np.ndarray
    table: np.ndarray  # (b, g, r, 3)
    domain: str  # "srgb" | "vlog"

    label: str = ""  # a readable name when the file is a content-addressed digest

    @property
    def name(self) -> str:
        return self.label or self.path.stem


def manifest_names(paths: list[Path]) -> dict[Path, str]:
    """Shipped cubes are named by digest; the manifest beside them knows the stock."""
    names: dict[Path, str] = {}
    for folder in {p.parent for p in paths}:
        manifest = folder / "manifest.json"
        if not manifest.exists():
            continue
        try:
            for entry in json.loads(manifest.read_text()).get("luts", []):
                cube = folder / f"{entry['digest']}.cube"
                if cube.exists():
                    names[cube] = f"{entry.get('film', entry.get('name', ''))}_{entry['digest'][:8]}"
        except (json.JSONDecodeError, KeyError):
            continue
    return names


def load_cube(path: Path, domain: str) -> Cube:
    title = path.stem
    size = 0
    dmin = np.zeros(3)
    dmax = np.ones(3)
    rows: list[list[float]] = []
    for raw in path.read_text().splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        key, _, rest = line.partition(" ")
        if key == "TITLE":
            title = rest.strip().strip('"')
        elif key == "LUT_3D_SIZE":
            size = int(rest)
        elif key == "LUT_1D_SIZE":
            raise SystemExit(f"{path.name}: 1D tables are not reviewed here")
        elif key == "DOMAIN_MIN":
            dmin = np.array([float(v) for v in rest.split()])
        elif key == "DOMAIN_MAX":
            dmax = np.array([float(v) for v in rest.split()])
        else:
            parts = line.split()
            if len(parts) == 3:
                rows.append([float(v) for v in parts])
    if size < 2 or len(rows) != size ** 3:
        raise SystemExit(f"{path.name}: expected {size ** 3} rows, found {len(rows)}")
    table = np.array(rows, dtype=np.float64).reshape(size, size, size, 3)  # red fastest → [b][g][r]
    if domain == "auto":
        domain = "vlog" if "_vlog_" in path.stem or "vlog" in title.lower() else "srgb"
    return Cube(path, title, size, dmin, dmax, table, domain)


def encode_for_domain(linear: np.ndarray, domain: str) -> np.ndarray:
    """Working-linear sRGB (…,3) → what the table expects on its input (LUTAdapter.encoded)."""
    if domain == "srgb":
        return srgb_encode(linear)
    if domain == "vlog":
        return vlog_encode(np.clip(linear, 0, None) @ REC709_TO_VGAMUT.T)
    raise ValueError(domain)


def sample(cube: Cube, encoded: np.ndarray) -> np.ndarray:
    """Trilinear sample, inputs normalised over the declared domain and clamped (LUTAdapter.sample)."""
    p = (encoded - cube.dmin) / (cube.dmax - cube.dmin)
    cell = np.clip(p, 0.0, 1.0) * (cube.size - 1)
    i0 = np.minimum(np.floor(cell).astype(int), cube.size - 2)
    f = cell - i0
    r0, g0, b0 = i0[..., 0], i0[..., 1], i0[..., 2]
    fr, fg, fb = f[..., 0:1], f[..., 1:2], f[..., 2:3]
    t = cube.table

    def at(di, dj, dk):
        return t[b0 + dk, g0 + dj, r0 + di]

    c00 = at(0, 0, 0) * (1 - fr) + at(1, 0, 0) * fr
    c10 = at(0, 1, 0) * (1 - fr) + at(1, 1, 0) * fr
    c01 = at(0, 0, 1) * (1 - fr) + at(1, 0, 1) * fr
    c11 = at(0, 1, 1) * (1 - fr) + at(1, 1, 1) * fr
    c0 = c00 * (1 - fg) + c10 * fg
    c1 = c01 * (1 - fg) + c11 * fg
    return c0 * (1 - fb) + c1 * fb


def apply(cube: Cube | None, linear: np.ndarray) -> np.ndarray:
    """Working-linear (…,3) → display-encoded output (…,3), clamped like CIColorCube."""
    if cube is None:
        return srgb_encode(linear)
    return np.clip(sample(cube, encode_for_domain(linear, cube.domain)), 0.0, 1.0)


# --------------------------------------------------------------------------
# Synthetic targets. Patch values are the commonly published 8-bit sRGB
# averages for the X-Rite ColorChecker Classic; the skin set is a spread from
# light to deep, chosen to sit in the usual skin-hue window (20°–50° hab).

COLORCHECKER = [
    ("dark skin", (115, 82, 68)), ("light skin", (194, 150, 130)), ("blue sky", (98, 122, 157)),
    ("foliage", (87, 108, 67)), ("blue flower", (133, 128, 177)), ("bluish green", (103, 189, 170)),
    ("orange", (214, 126, 44)), ("purplish blue", (80, 91, 166)), ("moderate red", (193, 90, 99)),
    ("purple", (94, 60, 108)), ("yellow green", (157, 188, 64)), ("orange yellow", (224, 163, 46)),
    ("blue", (56, 61, 150)), ("green", (70, 148, 73)), ("red", (175, 54, 60)),
    ("yellow", (231, 199, 31)), ("magenta", (187, 86, 149)), ("cyan", (8, 133, 161)),
    ("white", (243, 243, 242)), ("neutral 8", (200, 200, 200)), ("neutral 6.5", (160, 160, 160)),
    ("neutral 5", (122, 122, 121)), ("neutral 3.5", (85, 85, 85)), ("black", (52, 52, 52)),
]
SKIN = [(255, 224, 196), (241, 194, 165), (224, 172, 138), (198, 134, 98), (141, 85, 56), (89, 47, 32)]
RAMP_STOPS = np.round(np.arange(-8.0, 3.0 + 1e-9, 1 / 3), 4)
FINE_STOPS = np.arange(-8.0, 3.0, 0.02)


def linear_of_8bit(values) -> np.ndarray:
    return srgb_decode(np.array(values, dtype=np.float64) / 255.0)


def grey_linear(stops: np.ndarray) -> np.ndarray:
    y = MID_GREY * np.exp2(stops)
    return np.stack([y, y, y], axis=-1)


def hue_sweep_linear() -> np.ndarray:
    """(3 saturations, 24 hues, 3) in linear, built from HSV at display value 0.7."""
    hues = np.arange(0, 360, 15)
    out = np.zeros((3, len(hues), 3))
    for si, s in enumerate((0.33, 0.66, 1.0)):
        for hi, h in enumerate(hues):
            c = 0.7 * s
            x = c * (1 - abs((h / 60) % 2 - 1))
            m = 0.7 - c
            r, g, b = {0: (c, x, 0), 1: (x, c, 0), 2: (0, c, x), 3: (0, x, c), 4: (x, 0, c), 5: (c, 0, x)}[int(h // 60) % 6]
            out[si, hi] = srgb_decode(np.array([r + m, g + m, b + m]))
    return out


# --------------------------------------------------------------------------
# Metrics.


@dataclass
class Verdict:
    cube: str
    domain: str
    metrics: dict = field(default_factory=dict)
    flags: list[str] = field(default_factory=list)

    def warn(self, text: str):
        self.flags.append(f"WARN {text}")

    def fail(self, text: str):
        self.flags.append(f"FAIL {text}")

    @property
    def summary(self) -> str:
        return "OK" if not self.flags else "; ".join(self.flags)


def measure(cube: Cube) -> Verdict:
    v = Verdict(cube.name, cube.domain)
    m = v.metrics
    t = cube.table
    if not np.isfinite(t).all():
        v.fail("table has NaN/inf")
    if t.min() < -1e-6 or t.max() > 1 + 1e-6:
        v.fail(f"table values outside 0…1 ({t.min():.3f}…{t.max():.3f})")
    if t[0, 0, 0].mean() > t[-1, -1, -1].mean():
        v.fail("grey axis inverted (black corner brighter than white corner)")

    # Grey axis.
    ramp = apply(cube, grey_linear(RAMP_STOPS))
    lab = lab_from_display(ramp)
    L = lab[..., 0]
    mid = float(apply(cube, grey_linear(np.array([0.0])))[0].mean())
    m["mid_grey_out"] = round(mid, 4)
    if abs(mid - 0.4613) > 0.03:
        v.warn(f"mid-grey moved to {mid:.3f} (0.461 expected)")

    # "Black" is L* under 1: the base's own black at −8 is 0.6 and it sits
    # at 2.5 by −6, so a floor that follows the base must not trip this.
    black = [s for s, l in zip(RAMP_STOPS, L) if l < 1.0]
    stops_to_black = -max(black) if black else None
    m["stops_to_black"] = None if stops_to_black is None else round(float(stops_to_black), 2)
    if stops_to_black is not None and stops_to_black < 6:
        v.warn(f"black reached {stops_to_black:.1f} stops under mid-grey")

    white = [s for s, r in zip(RAMP_STOPS, ramp) if r.min() > 0.99]
    m["stops_to_white"] = None if not white else round(float(min(white)), 2)
    # White in → what out: the paper's white point. A print's diffuse white
    # sits well under paper white (~0.85 on every stock before the scanner
    # white step), which next to the original reads as muted highlights.
    white_out = float(apply(cube, np.ones((1, 3)))[0].mean())
    m["white_out"] = round(white_out, 4)
    if white_out < 0.98:
        v.warn(f"white in comes out {white_out:.3f} (muted highlights)")

    def sep(lo, hi):
        sel = (RAMP_STOPS >= lo - 1e-6) & (RAMP_STOPS <= hi + 1e-6)
        ls, ss = L[sel], RAMP_STOPS[sel]
        return float((ls[-1] - ls[0]) / (ss[-1] - ss[0]))

    m["shadow_sep_Lstar_per_stop"] = round(sep(-6, -4), 2)
    if m["shadow_sep_Lstar_per_stop"] < 1.5:
        v.warn(f"shadow separation {m['shadow_sep_Lstar_per_stop']:.1f} L*/stop over −6…−4")
    m["deep_shadow_sep_Lstar_per_stop"] = round(sep(-8, -6), 2)
    # The lows against the digital render (screen is the reference): how
    # much of the base's separation over −6…−2 survives, and where the
    # floor sits. The input lift alone left 60–70 % and L* ~2 at −8.
    base_L = lab_from_display(apply(None, grey_linear(RAMP_STOPS)))[..., 0]
    sel = (RAMP_STOPS >= -6 - 1e-6) & (RAMP_STOPS <= -2 + 1e-6)
    m["shadow_sep_vs_base"] = round(float((L[sel][-1] - L[sel][0]) / (base_L[sel][-1] - base_L[sel][0])), 2)
    m["black_floor_Lstar"] = round(float(L[0]), 2)
    if m["shadow_sep_vs_base"] < 0.75:
        v.warn(f"shadows keep {m['shadow_sep_vs_base']:.0%} of the base's separation over −6…−2")
    if m["black_floor_Lstar"] > 1.5:
        v.warn(f"black floor at L* {m['black_floor_Lstar']:.1f} (base 0.6)")
    m["highlight_sep_Lstar_per_stop"] = round(sep(1, 2.5), 2)
    if m["highlight_sep_Lstar_per_stop"] < 1.5:
        v.warn(f"highlight separation {m['highlight_sep_Lstar_per_stop']:.1f} L*/stop over +1…+2.5")
    # The top band, +2 stops to white (input 1.0): the paper's shoulder
    # squeezes it to ~5 L*/stop and the user reads that as "peaks muted".
    top_lin = grey_linear(np.array([2.0, 2.4739]))
    top_L = lab_from_display(apply(cube, top_lin))[..., 0]
    m["peak_sep_Lstar_per_stop"] = round(float((top_L[1] - top_L[0]) / 0.4739), 2)
    if m["peak_sep_Lstar_per_stop"] < 15:
        v.warn(f"peak highlights flat, {m['peak_sep_Lstar_per_stop']:.1f} L*/stop over +2…white")
    # And the band under it must not run hotter than the paper's midtones.
    m["upper_mid_sep_Lstar_per_stop"] = round(sep(0, 1), 2)
    m["lower_mid_sep_Lstar_per_stop"] = round(sep(-1, 0), 2)
    m["L_at_stops"] = {f"{s:+.0f}": round(float(l), 1) for s, l in zip(RAMP_STOPS, L) if abs(s - round(s)) < 1e-6}

    fine = lab_from_display(apply(cube, grey_linear(FINE_STOPS)))[..., 0]
    d = np.diff(fine)
    if (d < -0.05).any():
        v.fail(f"grey axis not monotonic (dip of {d.min():.2f} L* near {FINE_STOPS[int(d.argmin())]:+.2f} stops)")
    dd = np.diff(d)
    m["max_kink_Lstar"] = round(float(np.abs(dd).max()), 3)

    axis_sel = (RAMP_STOPS >= -5 - 1e-6) & (RAMP_STOPS <= 2 + 1e-6)
    c = chroma(lab[axis_sel])
    m["grey_axis_max_chroma"] = round(float(c.max()), 2)
    m["grey_axis_mean_ab"] = [round(float(lab[axis_sel, 1].mean()), 2), round(float(lab[axis_sel, 2].mean()), 2)]
    sh = (RAMP_STOPS >= -5 - 1e-6) & (RAMP_STOPS <= -2 + 1e-6)
    hl = (RAMP_STOPS >= 0.5 - 1e-6) & (RAMP_STOPS <= 2 + 1e-6)
    m["shadow_tint_ab"] = [round(float(lab[sh, 1].mean()), 2), round(float(lab[sh, 2].mean()), 2)]
    m["highlight_tint_ab"] = [round(float(lab[hl, 1].mean()), 2), round(float(lab[hl, 2].mean()), 2)]
    if c.max() > 10:
        v.warn(f"grey axis tinted, C* up to {c.max():.1f}")

    # ColorChecker at 0 EV.
    cc_lin = linear_of_8bit([p for _, p in COLORCHECKER])
    base = lab_from_display(apply(None, cc_lin))
    out = lab_from_display(apply(cube, cc_lin))
    dh = hue_delta(hue_deg(out), hue_deg(base))
    cr = chroma(out) / np.maximum(chroma(base), 1e-6)
    chromatic = slice(0, 18)
    m["cc_mean_abs_hue_shift"] = round(float(np.abs(dh[chromatic]).mean()), 1)
    worst = int(np.abs(dh[chromatic]).argmax())
    m["cc_max_hue_shift"] = [COLORCHECKER[worst][0], round(float(dh[worst]), 1)]
    m["cc_mean_chroma_ratio"] = round(float(cr[chromatic].mean()), 2)
    m["cc_mean_dL"] = round(float((out[chromatic, 0] - base[chromatic, 0]).mean()), 1)
    if m["cc_mean_abs_hue_shift"] > 12:
        v.warn(f"ColorChecker hues twist {m['cc_mean_abs_hue_shift']:.0f}° on average")
    m["skin_hue_shift"] = [round(float(dh[0]), 1), round(float(dh[1]), 1)]
    m["skin_chroma_ratio"] = [round(float(cr[0]), 2), round(float(cr[1]), 2)]
    if max(abs(dh[0]), abs(dh[1])) > 15:
        v.warn(f"skin hue shifts {dh[0]:+.0f}° / {dh[1]:+.0f}°")
    # Every print stock lifts dark-skin chroma by ×1.5–2 (the paper's contrast
    # at L* 40 does it), so the dark bound is looser than the light one.
    if not (0.6 <= cr[0] <= 2.0 and 0.6 <= cr[1] <= 1.5):
        v.warn(f"skin chroma ×{cr[0]:.2f} / ×{cr[1]:.2f}")

    # Hue sweep: how much of the ring the table clips that the base did not.
    sweep_lin = hue_sweep_linear()
    sweep, sweep_base = apply(cube, sweep_lin), apply(None, sweep_lin)
    clipped = ((sweep <= 1 / 255) | (sweep >= 254 / 255)) & ~((sweep_base <= 1 / 255) | (sweep_base >= 254 / 255))
    m["hue_sweep_newly_clipped_fraction_by_sat"] = [round(float(x), 2) for x in clipped.any(axis=-1).mean(axis=1)]
    return v


# --------------------------------------------------------------------------
# Fixture (the developbench --lut-probe dump).


def load_probe(stem: Path) -> np.ndarray:
    meta = json.loads(stem.with_suffix(".json").read_text())
    w, h = int(meta["width"]), int(meta["height"])
    data = np.fromfile(stem.with_suffix(".f32"), dtype=np.float32).reshape(h, w, 4)
    return data[..., :3].astype(np.float64)


def luma(display: np.ndarray) -> np.ndarray:
    return 0.2126 * display[..., 0] + 0.7152 * display[..., 1] + 0.0722 * display[..., 2]


def measure_fixture(cube: Cube | None, linear: np.ndarray, base_display: np.ndarray) -> dict:
    out = apply(cube, linear)
    y = luma(out)
    base_y = luma(base_display)
    dark = base_y <= np.percentile(base_y, 25)
    yd = y[dark]
    pct = lambda q: round(float(np.percentile(y, q)), 4)
    return {
        "p1": pct(1), "p5": pct(5), "p25": pct(25), "p50": pct(50), "p75": pct(75), "p95": pct(95), "p99": pct(99),
        "black_clip_pct": round(float((out.max(axis=-1) < 1 / 255).mean() * 100), 2),
        # The user's rule (2026-11-09): a LUT may never make more pixels
        # black than the render without it, or information is lost.
        "near_black_pct": round(float((y <= 1 / 255).mean() * 100), 3),
        "white_clip_pct": round(float((out.min(axis=-1) > 254 / 255).mean() * 100), 2),
        "dark_quarter_spread": round(float(np.percentile(yd, 90) - np.percentile(yd, 10)), 4),
        "dark_quarter_p50": round(float(np.percentile(yd, 50)), 4),
    }


def darkest_window(base_display: np.ndarray, size: int = 256) -> tuple[int, int]:
    from scipy.ndimage import uniform_filter
    y = luma(base_display)
    dark = (y <= np.percentile(y, 25)).astype(np.float64)
    density = uniform_filter(dark, size=size, mode="constant")
    h, w = y.shape
    half = size // 2
    density[:half, :] = -1
    density[h - half:, :] = -1
    density[:, :half] = -1
    density[:, w - half:] = -1
    cy, cx = np.unravel_index(int(density.argmax()), density.shape)
    return int(cy - half), int(cx - half)


def to_image(display: np.ndarray) -> Image.Image:
    return Image.fromarray((np.clip(display, 0, 1) * 255 + 0.5).astype(np.uint8), "RGB")


def render_fixture(cube: Cube, linear: np.ndarray, base_display: np.ndarray, out_dir: Path):
    out = apply(cube, linear)
    h, w = out.shape[:2]
    pair = Image.new("RGB", (w * 2 + 8, h), (40, 40, 40))
    pair.paste(to_image(base_display), (0, 0))
    pair.paste(to_image(out), (w + 8, 0))
    pair.thumbnail((1600, 1600))
    pair.save(out_dir / f"{cube.name}.png")
    y0, x0 = darkest_window(base_display)
    crop_b = to_image(base_display[y0:y0 + 256, x0:x0 + 256]).resize((512, 512), Image.NEAREST)
    crop_o = to_image(out[y0:y0 + 256, x0:x0 + 256]).resize((512, 512), Image.NEAREST)
    crops = Image.new("RGB", (512 * 2 + 8, 512), (40, 40, 40))
    crops.paste(crop_b, (0, 0))
    crops.paste(crop_o, (520, 0))
    crops.save(out_dir / f"{cube.name}-dark.png")


# --------------------------------------------------------------------------
# Proof sheets.

FONT = ImageFont.load_default(size=12)
SMALL = ImageFont.load_default(size=10)
BG = (46, 46, 46)
FG = (225, 225, 225)


def paint_patches(draw: ImageDraw.ImageDraw, x: int, y: int, display: np.ndarray, size: int, gap: int = 1):
    for i, rgb in enumerate(display):
        c = tuple(int(round(float(v) * 255)) for v in rgb)
        draw.rectangle([x + i * (size + gap), y, x + i * (size + gap) + size - 1, y + size - 1], fill=c)


def paint_gradient(img: Image.Image, x: int, y: int, display: np.ndarray, height: int):
    strip = to_image(np.repeat(display[None, :, :], height, axis=0))
    img.paste(strip, (x, y))


def base_and_lut_rows(draw, img, x, y, label, lin, cube, size, gap=1) -> int:
    draw.text((x, y), label, fill=FG, font=FONT)
    y += 16
    paint_patches(draw, x, y, apply(None, lin), size, gap)
    paint_patches(draw, x, y + size + 2, apply(cube, lin), size, gap)
    return y + 2 * size + 10


def cube_sheet(cube: Cube, verdict: Verdict, out_path: Path):
    patch, gap = 22, 1
    width = 24 + max(len(RAMP_STOPS) * (patch + gap), 24 * (patch + gap), len(FINE_STOPS)) + 24
    img = Image.new("RGB", (width, 1400), BG)
    d = ImageDraw.Draw(img)
    x, y = 24, 10
    d.text((x, y), f"{cube.title}   [{cube.domain} in → display out]   {verdict.summary}", fill=FG, font=FONT)
    y += 22
    y = base_and_lut_rows(d, img, x, y, "grey ramp, −8 … +3 stops around mid-grey, 1/3-stop steps (base / LUT)",
                          grey_linear(RAMP_STOPS), cube, patch, gap)
    for s in range(-8, 4):
        i = int(round((s + 8) * 3))
        d.text((x + i * (patch + gap), y - 8), f"{s:+d}", fill=FG, font=SMALL)
    y += 10
    d.text((x, y), "continuous ramp, −8 … +3 stops (base / LUT) — look for steps or reversals", fill=FG, font=FONT)
    y += 16
    paint_gradient(img, x, y, apply(None, grey_linear(FINE_STOPS)), 18)
    paint_gradient(img, x, y + 20, apply(cube, grey_linear(FINE_STOPS)), 18)
    y += 48
    cc = linear_of_8bit([p for _, p in COLORCHECKER])
    for ev in (-2.0, 0.0, 2.0):
        y = base_and_lut_rows(d, img, x, y, f"ColorChecker 24 at {ev:+.0f} EV (base / LUT)", cc * 2 ** ev, cube, patch, gap)
    skin = linear_of_8bit(SKIN)
    for ev in (-1.0, 0.0, 1.0):
        y = base_and_lut_rows(d, img, x, y, f"skin, light → deep, at {ev:+.0f} EV (base / LUT)", skin * 2 ** ev, cube, patch, gap)
    sweep = hue_sweep_linear()
    for si, s in enumerate((0.33, 0.66, 1.0)):
        y = base_and_lut_rows(d, img, x, y, f"hue sweep 0–345°, saturation {s:.2f} (base / LUT)", sweep[si], cube, patch, gap)
    m = verdict.metrics
    lines = [
        f"mid-grey → {m['mid_grey_out']:.3f}   white → {m['white_out']:.3f}   black at {m['stops_to_black']} stops   white at {m['stops_to_white']} stops",
        f"L*/stop: shadows −6…−4 {m['shadow_sep_Lstar_per_stop']} ({m['shadow_sep_vs_base']:.0%} of base over −6…−2, floor L* {m['black_floor_Lstar']}), deep −8…−6 {m['deep_shadow_sep_Lstar_per_stop']}, mids −1…0 {m['lower_mid_sep_Lstar_per_stop']}, 0…+1 {m['upper_mid_sep_Lstar_per_stop']}, highlights +1…+2.5 {m['highlight_sep_Lstar_per_stop']}, peak +2…white {m['peak_sep_Lstar_per_stop']}",
        f"grey axis: max C* {m['grey_axis_max_chroma']}, shadow tint a,b {m['shadow_tint_ab']}, highlight tint a,b {m['highlight_tint_ab']}",
        f"ColorChecker: mean |Δh| {m['cc_mean_abs_hue_shift']}°, worst {m['cc_max_hue_shift']}, chroma ×{m['cc_mean_chroma_ratio']}, ΔL* {m['cc_mean_dL']}",
        f"skin: Δh {m['skin_hue_shift']}°, chroma ×{m['skin_chroma_ratio']}",
    ]
    for line in lines:
        d.text((x, y), line, fill=FG, font=FONT)
        y += 15
    img.crop((0, 0, width, min(y + 10, img.height))).save(out_path)


def compare_sheet(cubes: list[Cube], verdicts: list[Verdict], out_path: Path):
    patch, gap = 14, 1
    label_w = 330
    ramp = grey_linear(RAMP_STOPS)
    cc = linear_of_8bit([p for _, p in COLORCHECKER])
    skin = linear_of_8bit(SKIN)
    row_h = patch + 6
    width = label_w + len(RAMP_STOPS) * (patch + gap) + 12 + 24 * (patch + gap) + 12 + 6 * (patch + gap) + 20
    img = Image.new("RGB", (width, 30 + row_h * (len(cubes) + 1) + 10), BG)
    d = ImageDraw.Draw(img)
    d.text((8, 6), "grey ramp −8…+3  |  ColorChecker 24  |  skin  — first row is the base (no LUT)", fill=FG, font=FONT)
    y = 30

    def row(label, cube):
        x = label_w
        d.text((8, y + 1), label, fill=FG, font=SMALL)
        paint_patches(d, x, y, apply(cube, ramp), patch, gap)
        x += len(RAMP_STOPS) * (patch + gap) + 12
        paint_patches(d, x, y, apply(cube, cc), patch, gap)
        x += 24 * (patch + gap) + 12
        paint_patches(d, x, y, apply(cube, skin), patch, gap)

    row("base", None)
    y += row_h
    for cube, verdict in zip(cubes, verdicts):
        name = cube.name
        if len(name) > 52:
            name = name[:24] + "…" + name[-27:]
        row(f"{name}  {'OK' if not verdict.flags else str(len(verdict.flags)) + ' flag(s)'}", cube)
        y += row_h
    img.save(out_path)


# --------------------------------------------------------------------------


def collect_cubes(args) -> list[Path]:
    paths: list[Path] = []
    for a in args:
        p = Path(a)
        if p.is_dir():
            paths.extend(sorted(p.glob("*.cube")))
        elif p.suffix == ".cube":
            paths.append(p)
    return paths


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("cubes", nargs="+", help=".cube files or directories of them")
    ap.add_argument("--out", required=True, type=Path)
    ap.add_argument("--domain", default="auto", choices=["auto", "srgb", "vlog"],
                    help="input encoding of the tables (auto: 'vlog' in the name, else sRGB)")
    ap.add_argument("--probe", type=Path, action="append", default=[],
                    help="developbench --lut-probe dump, without extension (repeatable)")
    ap.add_argument("--render-fixture", action="store_true",
                    help="also write the fixture through each table (the user's photo: for their eyes)")
    args = ap.parse_args()

    paths = collect_cubes(args.cubes)
    if not paths:
        print("no cubes given")
        return 2
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "targets").mkdir(exist_ok=True)

    probes = [(stem.name, load_probe(stem)) for stem in args.probe]
    probes = [(name, lin, apply(None, lin)) for name, lin in probes]
    if probes and args.render_fixture:
        for name, _, _ in probes:
            (args.out / "fixture" / name).mkdir(parents=True, exist_ok=True)

    labels = manifest_names(paths)
    paths.sort(key=lambda p: labels.get(p, p.stem))
    cubes, verdicts = [], []
    for path in paths:
        cube = load_cube(path, args.domain)
        cube.label = labels.get(path, "")
        verdict = measure(cube)
        for name, lin, base in probes:
            fixture = measure_fixture(cube, lin, base)
            verdict.metrics.setdefault("fixtures", {})[name] = fixture
            base_fixture = measure_fixture(None, lin, base)
            if fixture["near_black_pct"] > base_fixture["near_black_pct"] + 0.01:
                verdict.fail(f"{name}: {fixture['near_black_pct']:.3f}% near-black pixels, base {base_fixture['near_black_pct']:.3f}% (information lost)")
            if args.render_fixture:
                render_fixture(cube, lin, base, args.out / "fixture" / name)
        cube_sheet(cube, verdict, args.out / "targets" / f"{cube.name}.png")
        cubes.append(cube)
        verdicts.append(verdict)
        print(f"{cube.name}: {verdict.summary}")

    compare_sheet(cubes, verdicts, args.out / "compare.png")

    report = {"cubes": [{"cube": v.cube, "domain": v.domain, "flags": v.flags, "metrics": v.metrics} for v in verdicts]}
    report["fixture_base"] = {name: measure_fixture(None, lin, base) for name, lin, base in probes}
    (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")

    lines = ["| cube | in | mid-grey | white | black @ | L*/stop −6…−4 | L*/stop +1…+2.5 | grey C* | CC |Δh| | skin Δh | flags |",
             "|---|---|---|---|---|---|---|---|---|---|---|"]
    for v in verdicts:
        m = v.metrics
        lines.append(f"| {v.cube} | {v.domain} | {m['mid_grey_out']:.3f} | {m['white_out']:.3f} | {m['stops_to_black']} | {m['shadow_sep_Lstar_per_stop']} "
                     f"| {m['highlight_sep_Lstar_per_stop']} | {m['grey_axis_max_chroma']} | {m['cc_mean_abs_hue_shift']}° "
                     f"| {m['skin_hue_shift'][0]:+.0f}/{m['skin_hue_shift'][1]:+.0f}° | {v.summary} |")
    for name, _, _ in probes:
        fb = report["fixture_base"][name]
        lines += ["", f"Fixture `{name}` (base: p25 {fb['p25']}, p50 {fb['p50']}, p95 {fb['p95']}, "
                      f"dark-quarter spread {fb['dark_quarter_spread']}):", "",
                  "| cube | p5 | p25 | p50 | p95 | black clip % | white clip % | dark-quarter spread |", "|---|---|---|---|---|---|---|---|"]
        for v in verdicts:
            f = v.metrics["fixtures"][name]
            lines.append(f"| {v.cube} | {f['p5']} | {f['p25']} | {f['p50']} | {f['p95']} | {f['black_clip_pct']} | {f['white_clip_pct']} | {f['dark_quarter_spread']} |")
    (args.out / "report.md").write_text("\n".join(lines) + "\n")
    print(f"\nwrote {args.out / 'report.md'}, compare.png and {len(cubes)} target sheets")
    return 0


if __name__ == "__main__":
    sys.exit(main())
