#!/usr/bin/env python3
"""Develop-quality review: the Swift engine of the v0.1.4 Mac app against the
Rust engine, module by module.

    tools/quality/quality.py run [--images PATH…] [--modules a,b] [--scenarios x,y]
                                 [--engines swift,rust] [--out DIR] [--no-build]
    tools/quality/quality.py rerun RUN_DIR [--engines rust]   # one engine again, same crops
    tools/quality/quality.py report RUN_DIR        # measure and write the report again

`run` renders every scenario of `scenarios.json` on every picture with both
engines (each from its own decode of the same file), measures what each tool
*achieved* against that engine's own unedited render, and writes
`report.html`, `metrics.json` and `summary.json` into the run folder.

This is not a parity test. The two engines read a RAW with different
libraries and their sliders are scaled differently, so nothing here compares
pixels across engines. Every number is a property of one render (how much is
blown out, how noisy a flat area is) or of one engine's response to a tool
(how much highlight detail came back, how far the midtones moved while it
did). The verdicts compare those. README.md says what each number means.

Needs numpy, scipy and Pillow. Reads only the pictures it is given; writes
only inside the run folder (default build/quality/runs/<time>).
"""

from __future__ import annotations

import argparse
import datetime as dt
import html
import json
import os
import subprocess
import sys
from pathlib import Path

import numpy as np
from PIL import Image
from scipy import ndimage as ndi

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
SWIFT_PACKAGE = HERE / "swiftref"
CHROMA_NOISE_FLOOR = 1e-4
SWIFT_SCRATCH = REPO / "build" / "quality" / "swift-build"
RUST_BIN = REPO / "build" / "target" / "release" / "mirume-quality"
ENGINES = ("swift", "rust")
RAW_EXT = {".rw2", ".arw", ".dng", ".cr2", ".cr3", ".nef", ".raf", ".orf", ".pef"}
STILL_EXT = {".jpg", ".jpeg", ".tif", ".tiff", ".png", ".heic"}

# ---------------------------------------------------------------------------
# Rendering
# ---------------------------------------------------------------------------


def sh(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    return subprocess.run([str(c) for c in cmd], check=True, **kw)


def build(engines: tuple[str, ...]) -> None:
    env = dict(os.environ)
    env["PATH"] = f"{Path.home()}/.cargo/bin:" + env.get("PATH", "")
    if "rust" in engines:
        print("building mirume-quality and the RAW worker …", flush=True)
        sh(["cargo", "build", "--release", "--locked", "-q", "-p", "mirume-cli", "--bin", "mirume-quality"], cwd=REPO, env=env)
        sh(["cargo", "build", "--release", "--locked", "-q", "-p", "mirume-raw", "--features", "libraw",
            "--bin", "mirume-raw-worker"], cwd=REPO, env=env)
    if "swift" in engines:
        print("building swiftref …", flush=True)
        sh(["swift", "build", "-c", "release", "-q", "--package-path", SWIFT_PACKAGE, "--scratch-path", SWIFT_SCRATCH],
           cwd=REPO)


def swift_bin() -> Path:
    out = subprocess.run(["swift", "build", "-c", "release", "--package-path", str(SWIFT_PACKAGE),
                          "--scratch-path", str(SWIFT_SCRATCH), "--show-bin-path"],
                         check=True, capture_output=True, text=True, cwd=REPO)
    return Path(out.stdout.strip()) / "swiftref"


def load_suite(modules: set[str] | None, ids: set[str] | None) -> list[dict]:
    out = subprocess.run([str(RUST_BIN), "suite", str(HERE / "scenarios.json")], check=True, capture_output=True, text=True)
    scenarios = json.loads(out.stdout)["scenarios"]
    keep = []
    for s in scenarios:
        if s["id"] == "neutral" or ((modules is None or s["module"] in modules) and (ids is None or s["id"] in ids)):
            keep.append(s)
    return keep


def render(engine: str, job: dict, job_path: Path) -> None:
    job_path.write_text(json.dumps(job))
    cmd = [str(swift_bin()), str(job_path)] if engine == "swift" else [str(RUST_BIN), "render", str(job_path)]
    proc = subprocess.run(cmd)
    if proc.returncode != 0:
        print(f"  {engine}: renderer exited with {proc.returncode}", file=sys.stderr)


def load_view(folder: Path, scenario: str, view: str) -> np.ndarray | None:
    """One render as float32 sRGB-encoded values in 0…1, or None."""
    index_path = folder / "index.json"
    if not index_path.exists():
        return None
    index = _index_cache.get(index_path)
    if index is None:
        index = {(i["scenario"], i["view"]): i for i in json.loads(index_path.read_text())["images"]}
        _index_cache[index_path] = index
    entry = index.get((scenario, view))
    if entry is None:
        return None
    data = np.fromfile(folder / entry["file"], dtype="<u2")
    return (data.reshape(entry["height"], entry["width"], 3).astype(np.float32)) / 65535.0


_index_cache: dict[Path, dict] = {}

# ---------------------------------------------------------------------------
# Colour
# ---------------------------------------------------------------------------


def to_linear(d: np.ndarray) -> np.ndarray:
    return np.where(d <= 0.04045, d / 12.92, ((d + 0.055) / 1.055) ** 2.4)


def oklab(d: np.ndarray) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """sRGB-encoded picture → OKLab L, a, b."""
    lin = to_linear(d)
    r, g, b = lin[..., 0], lin[..., 1], lin[..., 2]
    l = np.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
    m = np.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
    s = np.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
    return (0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s)


def gauss(x: np.ndarray, sigma: float) -> np.ndarray:
    return ndi.gaussian_filter(x, sigma, mode="nearest")


def grad_mag(x: np.ndarray) -> np.ndarray:
    gy, gx = np.gradient(x)
    return np.hypot(gx, gy)


# ---------------------------------------------------------------------------
# Crops: where to look at 100 %
# ---------------------------------------------------------------------------


def pick_crops(neutral: np.ndarray, full_w: int, full_h: int, size: int) -> list[dict]:
    """Three square crops, chosen on the unedited overview: the brightest
    structured area, the darkest textured one, and the busiest midtones."""
    L, _, _ = oklab(neutral)
    h, w = L.shape
    win_w = max(8, int(round(size * w / full_w)))
    win_h = max(8, int(round(size * h / full_h)))
    texture = grad_mag(gauss(L, 1.0))

    def best(score: np.ndarray) -> tuple[float, float]:
        box = ndi.uniform_filter(score, size=(win_h, win_w), mode="constant")
        box[: win_h // 2, :] = -1
        box[h - win_h // 2:, :] = -1
        box[:, : win_w // 2] = -1
        box[:, w - win_w // 2:] = -1
        y, x = np.unravel_index(int(np.argmax(box)), box.shape)
        return (x + 0.5) / w, (y + 0.5) / h

    t = texture / (np.percentile(texture, 99) + 1e-6)
    bright = np.clip((L - 0.80) / 0.15, 0, 1)
    dark = np.clip((0.35 - L) / 0.25, 0, 1) * (L > 0.02)
    mid = np.exp(-(((L - 0.55) / 0.18) ** 2))
    picks = {
        "highlights": best(bright + 0.25 * bright * np.minimum(t, 1)),
        "shadows": best(dark * (0.4 + np.minimum(t, 1))),
        "detail": best(mid * np.minimum(t, 1)),
    }
    return [{"name": k, "cx": float(cx), "cy": float(cy), "size": size} for k, (cx, cy) in picks.items()]


# ---------------------------------------------------------------------------
# Measurements
# ---------------------------------------------------------------------------


def zones_of(neutral_L: np.ndarray) -> dict[str, np.ndarray]:
    """Shadows, midtones and highlights of one engine's unedited render, by
    rank and not by level: the darkest tenth, the middle, the brightest tenth.
    The two engines' tone curves differ, so the same levels would be different
    parts of the scene; the same ranks are (nearly) the same parts."""
    s = gauss(neutral_L, 1.5)
    p10, p35, p65, p90 = np.percentile(s, [10, 35, 65, 90])
    return {"sh": s <= p10, "mid": (s >= p35) & (s <= p65), "hl": s >= p90}


def noise_sigma(x: np.ndarray, flat: np.ndarray) -> float:
    hp = (x - gauss(x, 1.0))[flat]
    if hp.size < 64:
        return 0.0
    return float(1.4826 * np.median(np.abs(hp - np.median(hp))))


def absolute(d: np.ndarray) -> dict[str, float]:
    """Properties of one render on its own."""
    L, a, b = oklab(d)
    C = np.hypot(a, b)
    hi, lo = d.max(axis=2), d.min(axis=2)
    return {
        "L_mean": float(L.mean()),
        "L_p01": float(np.percentile(L, 1)),
        "L_p99": float(np.percentile(L, 99)),
        "chroma": float(C.mean()),
        "clip_hi": float((hi >= 0.995).mean()),
        "blown": float((lo >= 0.97).mean()),
        "clip_lo": float((hi <= 0.005).mean()),
        "contrast": float(np.percentile(L, 90) - np.percentile(L, 10)),
    }


def crop_detail(d: np.ndarray) -> dict[str, float]:
    """A 100 % crop on its own: sharpness and noise."""
    L, a, b = oklab(d)
    smooth = grad_mag(gauss(L, 3.0))
    flat = smooth <= np.percentile(smooth, 30)
    g = grad_mag(L)
    edge = g >= np.percentile(g, 95)
    return {
        "acutance": float(g[edge].mean()),
        "fine": float(np.sqrt(np.mean((L - gauss(L, 1.0)) ** 2))),
        "noise": noise_sigma(L, flat),
        "chroma_noise": float(np.hypot(noise_sigma(a, flat), noise_sigma(b, flat))),
        "L_mean": float(L.mean()),
        "chroma": float(np.hypot(a, b).mean()),
        "blown": float((d.min(axis=2) >= 0.97).mean()),
        **plateau(L, a, b),
    }


def plateau(L: np.ndarray, a: np.ndarray, b: np.ndarray) -> dict[str, float]:
    """The patch a sensor clipped, as it looks in this render: a featureless
    area at the top of the render's own range. A blown-out sun is one at any
    exposure; what tells a good rendering from a poor one is how the patch
    sits in the picture. `plateau_jump` is the colour difference (OKLab a, b)
    between the patch and the ring around it: a grey disc inside an orange
    glow scores high, a patch that carries the glow's colour inwards low.
    `plateau_edge` is how hard its outline is."""
    sd = np.sqrt(np.maximum(ndi.uniform_filter(L * L, 5) - ndi.uniform_filter(L, 5) ** 2, 0))
    top = L >= np.percentile(L, 99.9) - 0.03
    patch = ndi.binary_opening(top & (sd < 0.004), iterations=2)
    share = float(patch.mean())
    if share < 0.002:
        return {"plateau": share, "plateau_jump": 0.0, "plateau_edge": 0.0}
    ring = ndi.binary_dilation(patch, iterations=18) & ~ndi.binary_dilation(patch, iterations=4)
    rim = ndi.binary_dilation(patch, iterations=3) & ~ndi.binary_erosion(patch, iterations=2)
    if ring.sum() < 50 or rim.sum() < 50:
        return {"plateau": share, "plateau_jump": 0.0, "plateau_edge": 0.0}
    jump = float(np.hypot(a[patch].mean() - a[ring].mean(), b[patch].mean() - b[ring].mean()))
    return {"plateau": share, "plateau_jump": jump, "plateau_edge": float(grad_mag(L)[rim].mean())}


def effect(base: np.ndarray, scen: np.ndarray, zones: dict[str, np.ndarray]) -> dict[str, float]:
    """What a tool did, measured against the same engine's unedited render."""
    Lb, ab, bb = oklab(base)
    Ls, as_, bs = oklab(scen)
    Cb, Cs = np.hypot(ab, bb), np.hypot(as_, bs)
    out: dict[str, float] = {}
    hpb, hps = Lb - gauss(Lb, 2.0), Ls - gauss(Ls, 2.0)
    for name, mask in zones.items():
        out[f"dL_{name}"] = float((Ls[mask] - Lb[mask]).mean())
        db = float(np.sqrt(np.mean(hpb[mask] ** 2)))
        ds = float(np.sqrt(np.mean(hps[mask] ** 2)))
        out[f"detail_{name}"] = ds
        out[f"detail_gain_{name}"] = ds / max(db, 1e-4)
        out[f"range_{name}"] = float(np.percentile(Ls[mask], 95) - np.percentile(Ls[mask], 5))
        out[f"chroma_gain_{name}"] = float(Cs[mask].mean() / max(Cb[mask].mean(), 1e-4))
    # Hue drift where there is colour to have a hue.
    w = np.minimum(Cb, Cs)
    w = np.where(w > 0.02, w, 0)
    dh = np.angle(np.exp(1j * (np.arctan2(bs, as_) - np.arctan2(bb, ab))))
    out["hue_drift"] = float(np.degrees((np.abs(dh) * w).sum() / max(w.sum(), 1e-6)))
    out["chroma_gain"] = float(Cs.mean() / max(Cb.mean(), 1e-4))

    # Tone order: do brighter things stay brighter? A local tool bends this a
    # little; an inversion (a blown area pulled below its surroundings) more.
    sample = (slice(None, None, 4), slice(None, None, 4))
    xb, xs = Lb[sample].ravel(), Ls[sample].ravel()
    rb, rs = np.argsort(np.argsort(xb)), np.argsort(np.argsort(xs))
    out["tone_order"] = float(np.corrcoef(rb, rs)[0, 1])

    # Halos: in an area the unedited picture holds flat, a tool's change should
    # be flat too, right up to the next edge. A halo is the change bending as
    # it nears the edge. Mean slope of the change, near edges minus elsewhere.
    change = gauss(Ls - Lb, 1.5)
    slope = grad_mag(change)
    soft = grad_mag(gauss(Lb, 2.0))
    edges = soft >= np.percentile(soft, 97)
    near = ndi.binary_dilation(edges, iterations=14) & ~ndi.binary_dilation(edges, iterations=3)
    flat = soft <= np.percentile(soft, 50)
    if (near & flat).sum() > 200 and (flat & ~near).sum() > 200:
        out["halo"] = float(max(slope[near & flat].mean() - slope[flat & ~near].mean(), 0.0))
    else:
        out["halo"] = 0.0

    # Grey clipping: what was blown out has nothing to recover. Pulled down it
    # becomes a flat grey patch, the classic mark of a recovery that only
    # darkens. Share of the picture that was blown, is now below white, and is
    # featureless.
    blown = base.min(axis=2) >= 0.98
    pulled = blown & (scen.max(axis=2) < 0.95)
    local_sd = np.sqrt(np.maximum(ndi.uniform_filter(Ls * Ls, 5) - ndi.uniform_filter(Ls, 5) ** 2, 0))
    out["grey_clip"] = float((pulled & (local_sd < 0.004)).mean())
    out["blown_before"] = float(blown.mean())
    return out


def crop_effect(base: np.ndarray, scen: np.ndarray) -> dict[str, float]:
    b, s = crop_detail(base), crop_detail(scen)
    Lb, _, _ = oklab(base)
    Ls, _, _ = oklab(scen)
    over = np.maximum(Ls - ndi.maximum_filter(Lb, 5) - 0.0, 0) + np.maximum(ndi.minimum_filter(Lb, 5) - Ls, 0)
    return {
        "acutance_gain": s["acutance"] / max(b["acutance"], 1e-5),
        "fine_gain": s["fine"] / max(b["fine"], 1e-5),
        "noise_gain": s["noise"] / max(b["noise"], 1e-5),
        # Below CHROMA_NOISE_FLOOR nobody sees it, and the ratio of two such
        # numbers is noise itself (a monochrome sensor has none at all).
        "chroma_noise_gain": max(s["chroma_noise"], CHROMA_NOISE_FLOOR) / max(b["chroma_noise"], CHROMA_NOISE_FLOOR),
        "noise": s["noise"],
        "chroma_noise": s["chroma_noise"],
        "acutance": s["acutance"],
        "overshoot": float(over.mean()),
        "dL": s["L_mean"] - b["L_mean"],
        "chroma_gain": s["chroma"] / max(b["chroma"], 1e-4),
        "blown": s["blown"],
    }


# ---------------------------------------------------------------------------
# Verdicts
# ---------------------------------------------------------------------------
# One rule: (metric, which way is better, relative tolerance, absolute
# tolerance, what it means). Rust is "worse" when it is on the wrong side of
# Swift by more than both tolerances allow, "better" on the right side.
# `target` rules want closeness to a value rather than a direction.

HI, LO = "higher", "lower"
RULES: dict[str, list[tuple[str, str, float, float, str]]] = {
    "base": [
        ("abs.blown", LO, 0.25, 0.002, "share of the picture blown to white"),
        ("abs.clip_lo", LO, 0.25, 0.002, "share crushed to black"),
        ("crop.detail.acutance", HI, 0.12, 0.0, "edge sharpness at 100 %"),
        ("crop.shadows.noise", LO, 0.25, 0.0005, "shadow noise at 100 %"),
        ("crop.shadows.chroma_noise", LO, 0.25, 0.0005, "shadow colour noise at 100 %"),
    ],
    "highlights": [
        ("fx.detail_gain_hl", HI, 0.12, 0.03, "detail recovered in the highlights"),
        ("fx.range_hl", HI, 0.15, 0.01, "tonal range left in the highlights"),
        ("fx.grey_clip", LO, 0.0, 0.0005, "blown areas pulled to flat grey"),
        ("crop.highlights.plateau_jump", LO, 0.25, 0.01, "colour break between a blown-out patch and its surroundings"),
        ("fx.selectivity", LO, 0.25, 0.04, "how far midtones moved per unit of highlight pull"),
        ("fx.halo", LO, 0.30, 0.0004, "halos at edges"),
        ("fx.tone_order", HI, 0.0, 0.01, "brighter stays brighter"),
    ],
    "shadows": [
        ("fx.detail_gain_sh", HI, 0.12, 0.03, "detail opened in the shadows"),
        ("fx.selectivity", LO, 0.25, 0.04, "how far midtones moved per unit of shadow lift"),
        ("fx.halo", LO, 0.30, 0.0004, "halos at edges"),
        ("cropfx.shadows.noise_gain", LO, 0.20, 0.0, "noise amplified in the lifted shadows"),
        ("cropfx.shadows.chroma_noise_gain", LO, 0.20, 0.0, "colour noise amplified in the lifted shadows"),
        ("fx.hue_drift", LO, 0.30, 1.5, "hue drift"),
    ],
    "hdr": [
        ("fx.detail_gain_hl", HI, 0.12, 0.03, "detail recovered in the highlights"),
        ("fx.detail_gain_sh", HI, 0.12, 0.03, "detail opened in the shadows"),
        ("fx.grey_clip", LO, 0.0, 0.0005, "blown areas pulled to flat grey"),
        ("crop.highlights.plateau_jump", LO, 0.25, 0.01, "colour break between a blown-out patch and its surroundings"),
        ("fx.halo", LO, 0.30, 0.0004, "halos at edges"),
        ("fx.tone_order", HI, 0.0, 0.01, "brighter stays brighter"),
    ],
    "exposure": [
        ("fx.grey_clip", LO, 0.0, 0.0005, "blown areas pulled to flat grey"),
        ("crop.highlights.plateau_jump", LO, 0.25, 0.01, "colour break between a blown-out patch and its surroundings"),
        ("fx.detail_gain_hl", HI, 0.12, 0.03, "highlight detail after the change"),
        ("fx.hue_drift", LO, 0.30, 1.5, "hue drift"),
        ("abs.blown", LO, 0.25, 0.002, "share of the picture blown to white"),
    ],
    "contrast": [
        ("fx.hue_drift", LO, 0.30, 1.5, "hue drift"),
        ("abs.blown", LO, 0.25, 0.002, "share blown to white"),
        ("abs.clip_lo", LO, 0.25, 0.002, "share crushed to black"),
    ],
    "saturation": [
        ("fx.hue_drift", LO, 0.30, 1.5, "hue drift"),
        ("abs.clip_hi", LO, 0.25, 0.003, "share with a channel at its limit"),
    ],
    "white_balance": [
        ("abs.clip_hi", LO, 0.25, 0.003, "share with a channel at its limit"),
        ("fx.detail_gain_hl", HI, 0.12, 0.03, "highlight detail kept"),
    ],
    "clarity": [
        ("fx.detail_gain_mid", HI, 0.15, 0.03, "local contrast gained in the midtones"),
        ("fx.halo", LO, 0.30, 0.0004, "halos at edges"),
        ("cropfx.shadows.noise_gain", LO, 0.20, 0.0, "noise amplified"),
        ("fx.hue_drift", LO, 0.30, 1.5, "hue drift"),
    ],
    "structure": [
        ("cropfx.detail.fine_gain", HI, 0.15, 0.03, "fine texture gained at 100 %"),
        ("fx.halo", LO, 0.30, 0.0004, "halos at edges"),
        ("cropfx.shadows.noise_gain", LO, 0.20, 0.0, "noise amplified"),
    ],
    "dehaze": [
        ("fx.detail_gain_hl", HI, 0.15, 0.03, "contrast gained in the hazy (bright) part"),
        ("fx.halo", LO, 0.30, 0.0004, "halos at edges"),
        ("fx.hue_drift", LO, 0.30, 2.0, "hue drift"),
        ("abs.clip_lo", LO, 0.25, 0.002, "share crushed to black"),
    ],
    "adaptive_tone": [
        ("fx.halo", LO, 0.30, 0.0004, "halos at edges"),
        ("fx.tone_order", HI, 0.0, 0.01, "brighter stays brighter"),
    ],
    "sharpening": [
        ("cropfx.detail.acutance_gain", HI, 0.10, 0.02, "edge sharpness gained"),
        ("cropfx.detail.overshoot", LO, 0.30, 0.0005, "overshoot at edges"),
        ("cropfx.shadows.noise_gain", LO, 0.20, 0.0, "noise amplified"),
    ],
    "noise": [
        ("cropfx.shadows.noise", LO, 0.15, 0.0003, "luminance noise left"),
        ("cropfx.shadows.chroma_noise", LO, 0.15, 0.0003, "colour noise left"),
        ("cropfx.detail.acutance_gain", HI, 0.10, 0.02, "edge sharpness kept"),
    ],
    "curves": [("fx.hue_drift", LO, 0.30, 1.5, "hue drift")],
    "color": [("abs.clip_hi", LO, 0.25, 0.003, "share with a channel at its limit")],
    "monochrome": [
        ("abs.chroma", LO, 0.0, 0.002, "colour left in a black-and-white picture"),
        ("crop.shadows.noise", LO, 0.25, 0.0005, "shadow noise at 100 %"),
    ],
    "finish": [],
}
RULES["highlights_up"] = [r for r in RULES["exposure"]]
RULES["shadows_down"] = [("abs.clip_lo", LO, 0.25, 0.002, "share crushed to black"), ("fx.hue_drift", LO, 0.30, 1.5, "hue drift")]
RULES["clarity_soft"] = [("fx.halo", LO, 0.30, 0.0004, "halos at edges")]


def lookup(m: dict, key: str):
    cur = m
    for part in key.split("."):
        if not isinstance(cur, dict) or part not in cur:
            return None
        cur = cur[part]
    return cur


def verdicts(module: str, swift: dict, rust: dict) -> list[dict]:
    out = []
    for key, better, rel, tol, meaning in RULES.get(module, []):
        a, b = lookup(swift, key), lookup(rust, key)
        if a is None or b is None:
            continue
        margin = max(tol, rel * abs(a))
        delta = (b - a) if better == HI else (a - b)  # positive = Rust better
        state = "better" if delta > margin else "worse" if delta < -margin else "similar"
        out.append({"metric": key, "meaning": meaning, "swift": a, "rust": b, "better": better, "state": state,
                    "severity": abs(delta) / margin if margin > 0 else 0.0})
    return out


# ---------------------------------------------------------------------------
# Analysis of one run
# ---------------------------------------------------------------------------


def analyse_image(run: Path, manifest: dict, image: dict, refresh: tuple[str, ...]) -> dict:
    """Measures one picture: every scenario, engine and view. `refresh` names
    the engines whose report pictures must be written again (just re-rendered)."""
    img_dir = run / "img"
    name = image["name"]
    folder = run / "renders" / name
    views = ["overview"] + [c["name"] for c in image["crops"]]
    neutral, zones = {}, {}
    for e in manifest["engines"]:
        n = load_view(folder / e, "neutral", "overview")
        if n is not None:
            neutral[e] = n
            zones[e] = zones_of(oklab(n)[0])
    entry = {"name": name, "crops": image["crops"], "scenarios": []}
    for sc in manifest["scenarios"]:
        row = {"id": sc["id"], "module": sc["module"], "label": sc["label"], "engines": {}, "pictures": {}}
        for e in manifest["engines"]:
            if e not in neutral:
                continue
            over = load_view(folder / e, sc["id"], "overview")
            if over is None:
                continue
            m: dict = {"abs": absolute(over), "crop": {}, "cropfx": {}}
            if sc["id"] != "neutral" and over.shape == neutral[e].shape:
                fx = effect(neutral[e], over, zones[e])
                main = "hl" if abs(fx["dL_hl"]) >= abs(fx["dL_sh"]) else "sh"
                fx["selectivity"] = abs(fx["dL_mid"]) / max(abs(fx[f"dL_{main}"]), 1e-3)
                m["fx"] = fx
            for view in views:
                d = over if view == "overview" else load_view(folder / e, sc["id"], view)
                if d is None:
                    continue
                if view != "overview":
                    m["crop"][view] = crop_detail(d)
                    base = load_view(folder / e, "neutral", view)
                    if sc["id"] != "neutral" and base is not None and base.shape == d.shape:
                        m["cropfx"][view] = crop_effect(base, d)
                jpg = f"{name}__{sc['id']}__{view}__{e}.jpg"
                out = img_dir / jpg
                if e in refresh or not out.exists():
                    Image.fromarray((np.clip(d, 0, 1) * 255 + 0.5).astype(np.uint8)).save(out, quality=86)
                row["pictures"].setdefault(view, {})[e] = f"img/{jpg}"
            row["engines"][e] = m
        if "swift" in row["engines"] and "rust" in row["engines"]:
            row["verdicts"] = verdicts(sc["module"], row["engines"]["swift"], row["engines"]["rust"])
        entry["scenarios"].append(row)
    return entry


def analyse(run: Path, refresh: tuple[str, ...] = ()) -> dict:
    from concurrent.futures import ProcessPoolExecutor

    manifest = json.loads((run / "run.json").read_text())
    (run / "img").mkdir(exist_ok=True)
    images = manifest["images"]
    print(f"measuring {len(images)} picture(s) …", flush=True)
    workers = max(1, min(len(images), (os.cpu_count() or 2) // 2))
    if workers > 1:
        with ProcessPoolExecutor(max_workers=workers) as pool:
            entries = list(pool.map(analyse_image, [run] * len(images), [manifest] * len(images), images,
                                    [refresh] * len(images)))
    else:
        entries = [analyse_image(run, manifest, image, refresh) for image in images]
    results = {"created": manifest["created"], "images": entries}
    (run / "metrics.json").write_text(json.dumps(results, indent=1))
    summary = summarise(results)
    (run / "summary.json").write_text(json.dumps(summary, indent=1))
    (run / "report.html").write_text(report_html(results, summary))
    print_summary(summary)
    print(f"\nreport: {run / 'report.html'}")
    return summary


def summarise(results: dict) -> dict:
    modules: dict[str, dict] = {}
    findings, gains = [], []
    for image in results["images"]:
        for row in image["scenarios"]:
            mod = modules.setdefault(row["module"], {"checks": 0, "worse": 0, "better": 0, "similar": 0})
            for v in row.get("verdicts", []):
                mod["checks"] += 1
                mod[v["state"]] += 1
                if v["state"] != "similar":
                    (findings if v["state"] == "worse" else gains).append(
                        {"image": image["name"], "scenario": row["id"], "module": row["module"], **v})
    findings.sort(key=lambda f: -f["severity"])
    gains.sort(key=lambda f: -f["severity"])
    return {"modules": modules, "worse": findings, "better": gains}


def print_summary(summary: dict) -> None:
    print("\nmodule            checks  worse  similar  better   (Rust against Swift)")
    for name, m in sorted(summary["modules"].items(), key=lambda kv: -kv[1]["worse"]):
        if m["checks"]:
            print(f"{name:<16} {m['checks']:>7} {m['worse']:>6} {m['similar']:>8} {m['better']:>7}")
    for title, key, count in (("largest gaps (Rust worse)", "worse", 15), ("largest leads (Rust better)", "better", 8)):
        if summary.get(key):
            print(f"\n{title}:")
            for f in summary[key][:count]:
                print(f"  {f['severity']:>5.1f}×  {f['image']:<26} {f['scenario']:<32} {f['meaning']}: "
                      f"swift {fmt(f['swift'])}, rust {fmt(f['rust'])}")


def fmt(v) -> str:
    if v is None:
        return "–"
    a = abs(v)
    if a == 0:
        return "0"
    if a >= 100:
        return f"{v:.0f}"
    if a >= 1:
        return f"{v:.2f}"
    if a >= 0.01:
        return f"{v:.3f}"
    return f"{v:.5f}"


# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------

CSS = """
:root { color-scheme: dark; --bg:#3a3a3a; --panel:#2c2c2c; --ink:#e8e8e8; --dim:#a8a8a8; --line:#505050;
        --worse:#ff8a7a; --better:#8fd18f; }
* { box-sizing: border-box; }
body { margin:0; background:var(--bg); color:var(--ink); font:13px/1.45 -apple-system, system-ui, sans-serif; }
header { padding:20px 24px 8px; }
h1 { font-size:20px; margin:0 0 4px; font-weight:600; }
h2 { font-size:16px; margin:28px 24px 8px; font-weight:600; position:sticky; top:0; background:var(--bg); padding:8px 0; z-index:2; }
p.note { color:var(--dim); max-width:86ch; margin:4px 0; }
table { border-collapse:collapse; font-variant-numeric:tabular-nums; }
th, td { padding:3px 10px 3px 0; text-align:right; white-space:nowrap; }
th:first-child, td:first-child { text-align:left; white-space:normal; }
th { color:var(--dim); font-weight:500; border-bottom:1px solid var(--line); }
.worse { color:var(--worse); } .better { color:var(--better); } .similar { color:var(--dim); }
section.card { background:var(--panel); margin:10px 24px; padding:12px 14px; border-radius:8px; }
section.card h3 { margin:0 0 8px; font-size:14px; font-weight:600; }
section.card h3 small { color:var(--dim); font-weight:400; margin-left:8px; }
.flag { font-size:11px; padding:1px 7px; border-radius:9px; margin-left:8px; border:1px solid currentColor; }
.pairs { display:grid; grid-template-columns:repeat(auto-fit, minmax(300px, 1fr)); gap:10px; margin-bottom:10px; }
.pair { cursor:pointer; }
.pair .two { display:grid; grid-template-columns:1fr 1fr; gap:2px; }
.pair img { width:100%; height:auto; display:block; background:#222; }
.pair .cap { display:grid; grid-template-columns:1fr 1fr; color:var(--dim); font-size:11px; padding-top:2px; }
.pair.wide { grid-column:1 / -1; }
nav { padding:0 24px 8px; display:flex; flex-wrap:wrap; gap:6px 14px; }
nav a { color:var(--ink); }
details summary { cursor:pointer; color:var(--dim); margin:4px 0; }
#flip { position:fixed; inset:0; background:#1f1f1f; display:none; z-index:10; align-items:center; justify-content:center; }
#flip img { max-width:100vw; max-height:100vh; }
#flip .tag { position:fixed; top:12px; left:16px; font-size:15px; font-weight:600; background:#000a; padding:4px 10px; border-radius:6px; }
#flip .hint { position:fixed; bottom:12px; left:16px; color:var(--dim); }
@media (max-width:700px) { section.card, h2 { margin-left:10px; margin-right:10px; } header, nav { padding-left:10px; padding-right:10px; } }
"""

JS = """
const flip = document.getElementById('flip'), big = flip.querySelector('img'), tag = flip.querySelector('.tag');
let pair = null, which = 0;
function show() { big.src = pair[which].src; tag.textContent = pair[which].dataset.engine; }
document.addEventListener('click', e => {
  const p = e.target.closest('.pair');
  if (flip.style.display === 'flex') { if (e.target === big) { which = 1 - which; show(); } else { flip.style.display = 'none'; } return; }
  if (!p) return;
  pair = p.querySelectorAll('img'); which = e.target.tagName === 'IMG' ? [...pair].indexOf(e.target) : 0;
  flip.style.display = 'flex'; show();
});
document.addEventListener('keydown', e => {
  if (flip.style.display !== 'flex') return;
  if (e.key === 'Escape') flip.style.display = 'none'; else { which = 1 - which; show(); }
});
"""

VIEW_TITLES = {"overview": "Whole picture", "highlights": "100 %: highlights", "shadows": "100 %: shadows", "detail": "100 %: detail"}


def report_html(results: dict, summary: dict) -> str:
    e = html.escape
    parts = [f"<!doctype html><html lang='en'><meta charset='utf-8'><meta name='viewport' content='width=device-width, initial-scale=1'>"
             f"<title>Develop quality</title><style>{CSS}</style><body>",
             f"<header><h1>Develop quality: Swift engine against Rust engine</h1>"
             f"<p class='note'>Run of {e(results['created'])}. Left is always the Swift engine of the v0.1.4 Mac app, right the Rust engine. "
             "Click a pair to see it large; click again or press any key to flip between the two engines in place, Esc to close.</p>"
             "<p class='note'>The numbers do not compare pixels between engines. Each is what one engine's tool achieved against "
             "that engine's own unedited render, and the verdict compares those achievements.</p></header>"]

    parts.append("<section class='card'><h3>Scorecard <small>Rust against Swift, checks per module</small></h3><table>"
                 "<tr><th>Module</th><th>Checks</th><th>Worse</th><th>Similar</th><th>Better</th></tr>")
    for name, m in sorted(summary["modules"].items(), key=lambda kv: -kv[1]["worse"]):
        if m["checks"]:
            parts.append(f"<tr><td>{e(name)}</td><td>{m['checks']}</td><td class='{'worse' if m['worse'] else 'similar'}'>{m['worse']}</td>"
                         f"<td class='similar'>{m['similar']}</td><td class='{'better' if m['better'] else 'similar'}'>{m['better']}</td></tr>")
    parts.append("</table></section>")

    if summary["worse"]:
        parts.append("<section class='card'><h3>Largest gaps <small>how many tolerances Rust is behind</small></h3><table>"
                     "<tr><th>What</th><th>Picture</th><th>Scenario</th><th>Swift</th><th>Rust</th><th>Gap</th></tr>")
        for f in summary["worse"][:40]:
            anchor = f"{f['image']}--{f['scenario']}"
            parts.append(f"<tr><td>{e(f['meaning'])}</td><td>{e(f['image'])}</td><td><a href='#{e(anchor)}' style='color:inherit'>{e(f['scenario'])}</a></td>"
                         f"<td>{fmt(f['swift'])}</td><td class='worse'>{fmt(f['rust'])}</td><td>{f['severity']:.1f}×</td></tr>")
        parts.append("</table></section>")

    parts.append("<nav>" + "".join(f"<a href='#{e(i['name'])}'>{e(i['name'])}</a>" for i in results["images"]) + "</nav>")

    for image in results["images"]:
        parts.append(f"<h2 id='{e(image['name'])}'>{e(image['name'])}</h2>")
        for row in image["scenarios"]:
            vs = row.get("verdicts", [])
            worse = sum(v["state"] == "worse" for v in vs)
            better = sum(v["state"] == "better" for v in vs)
            flags = (f"<span class='flag worse'>{worse} worse</span>" if worse else "") + \
                    (f"<span class='flag better'>{better} better</span>" if better else "")
            parts.append(f"<section class='card' id='{e(image['name'])}--{e(row['id'])}'><h3>{e(row['label'])}"
                         f"<small>{e(row['module'])} · {e(row['id'])}</small>{flags}</h3><div class='pairs'>")
            for view, pics in row["pictures"].items():
                if "swift" not in pics and "rust" not in pics:
                    continue
                cls = "pair wide" if view == "overview" else "pair"
                imgs = "".join(f"<img loading='lazy' data-engine='{eng.capitalize()} · {e(row['label'])} · {e(VIEW_TITLES.get(view, view))}' src='{e(pics[eng])}' alt='{eng} {e(view)}'>"
                               for eng in ENGINES if eng in pics)
                parts.append(f"<div class='{cls}'><div class='two'>{imgs}</div><div class='cap'><span>Swift · {e(VIEW_TITLES.get(view, view))}</span><span>Rust</span></div></div>")
            parts.append("</div>")
            if vs:
                parts.append("<table><tr><th>Check</th><th>Swift</th><th>Rust</th><th>Better is</th><th>Rust is</th></tr>")
                for v in vs:
                    parts.append(f"<tr><td>{e(v['meaning'])}</td><td>{fmt(v['swift'])}</td><td>{fmt(v['rust'])}</td>"
                                 f"<td class='similar'>{v['better']}</td><td class='{v['state']}'>{v['state']}</td></tr>")
                parts.append("</table>")
            parts.append("<details><summary>All numbers</summary>" + all_numbers(row) + "</details></section>")
    parts.append("<div id='flip'><span class='tag'></span><img alt=''><span class='hint'>click or any key: flip engine · Esc: close</span></div>"
                 f"<script>{JS}</script></body></html>")
    return "".join(parts)


def all_numbers(row: dict) -> str:
    flat: dict[str, dict[str, float]] = {}

    def walk(prefix: str, node, engine: str) -> None:
        for k, v in node.items():
            key = f"{prefix}.{k}" if prefix else k
            if isinstance(v, dict):
                walk(key, v, engine)
            else:
                flat.setdefault(key, {})[engine] = v

    for engine, m in row["engines"].items():
        walk("", m, engine)
    rows = "".join(f"<tr><td>{html.escape(k)}</td><td>{fmt(v.get('swift'))}</td><td>{fmt(v.get('rust'))}</td></tr>"
                   for k, v in sorted(flat.items()))
    return f"<table><tr><th>Number</th><th>Swift</th><th>Rust</th></tr>{rows}</table>"


# ---------------------------------------------------------------------------
# Commands
# ---------------------------------------------------------------------------


def cmd_run(args) -> int:
    engines = tuple(e for e in ENGINES if e in args.engines.split(","))
    if not args.no_build:
        build(engines)
    images = []
    for p in args.images or [REPO / "examples"]:
        p = Path(p)
        found = sorted(p.iterdir()) if p.is_dir() else [p]
        images += [f.resolve() for f in found if f.suffix.lower() in RAW_EXT | STILL_EXT]
    # A RAW's own JPEG says nothing a RAW does not: skip companions.
    raws = {f.with_suffix("").name for f in images if f.suffix.lower() in RAW_EXT}
    images = [f for f in images if f.suffix.lower() in RAW_EXT or f.with_suffix("").name not in raws]
    if not images:
        print("no pictures to render", file=sys.stderr)
        return 2
    scenarios = load_suite(set(args.modules.split(",")) if args.modules else None,
                           set(args.scenarios.split(",")) if args.scenarios else None)
    stamp = dt.datetime.now().strftime("%Y-%m-%d_%H%M%S")
    run = Path(args.out).resolve() if args.out else REPO / "build" / "quality" / "runs" / stamp
    (run / "jobs").mkdir(parents=True, exist_ok=True)
    manifest = {"created": dt.datetime.now().strftime("%Y-%m-%d %H:%M"), "engines": list(engines),
                "scenarios": [{k: s[k] for k in ("id", "module", "label")} for s in scenarios], "images": []}
    print(f"{len(images)} picture(s) × {len(scenarios)} scenario(s) × {len(engines)} engine(s) → {run}", flush=True)

    for src in images:
        name = src.name
        print(f"\n== {name}", flush=True)
        folder = run / "renders" / name
        # Pass 1: the unedited overview from one engine decides where the 100 % crops go.
        probe_engine = engines[0]
        probe_dir = folder / "_probe"
        job = {"source": str(src), "outDir": str(probe_dir), "overviewLongEdge": args.long_edge, "crops": [],
               "scenarios": [{"id": "neutral", "recipe": scenarios[0]["recipe"]}]}
        render(probe_engine, job, run / "jobs" / f"{name}.probe.json")
        probe = load_view(probe_dir, "neutral", "overview")
        if probe is None:
            print(f"  could not render {name}; skipped", file=sys.stderr)
            continue
        index = json.loads((probe_dir / "index.json").read_text())
        crops = pick_crops(probe, index["fullWidth"], index["fullHeight"], args.crop)
        # Pass 2: everything, both engines. The base characteristics are the
        # RAW decode's own settings; a finished still has none.
        is_raw = src.suffix.lower() in RAW_EXT
        wanted = [s for s in scenarios if is_raw or s["module"] != "base" or s["id"] == "neutral"]
        for e in engines:
            job = {"source": str(src), "outDir": str(folder / e), "overviewLongEdge": args.long_edge, "crops": crops,
                   "scenarios": [{"id": s["id"], "recipe": s["recipe"]} for s in wanted]}
            render(e, job, run / "jobs" / f"{name}.{e}.json")
        manifest["images"].append({"name": name, "crops": crops})
        (run / "run.json").write_text(json.dumps(manifest, indent=1))
    analyse(run, refresh=engines)
    return 0


def cmd_rerun(args) -> int:
    """Render one engine again into an existing run, with the crops it already
    has. The Swift engine is frozen, so a change to the Rust engine only needs
    the Rust half rendered again."""
    run = Path(args.run).resolve()
    engines = tuple(e for e in ENGINES if e in args.engines.split(","))
    if not args.no_build:
        build(engines)
    manifest = json.loads((run / "run.json").read_text())
    for image in manifest["images"]:
        for e in engines:
            job_path = run / "jobs" / f"{image['name']}.{e}.json"
            if not job_path.exists():
                print(f"  no {e} job for {image['name']}; skipped", file=sys.stderr)
                continue
            print(f"\n== {image['name']} ({e})", flush=True)
            job = json.loads(job_path.read_text())
            job["outDir"] = str(run / "renders" / image["name"] / e)  # the run folder may have been copied
            render(e, job, job_path)
    _index_cache.clear()
    analyse(run, refresh=engines)
    return 0


def cmd_report(args) -> int:
    analyse(Path(args.run))
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run", help="render, measure and report")
    r.add_argument("--images", nargs="*", help="pictures or folders (default: examples/)")
    r.add_argument("--modules", help="only these modules, comma-separated (see scenarios.json)")
    r.add_argument("--scenarios", help="only these scenario ids, comma-separated")
    r.add_argument("--engines", default="swift,rust")
    r.add_argument("--out", help="run folder (default: build/quality/runs/<time>)")
    r.add_argument("--long-edge", type=int, default=1400, help="long edge of the overview render")
    r.add_argument("--crop", type=int, default=640, help="edge of the 100 %% crops")
    r.add_argument("--no-build", action="store_true", help="use the binaries as they are")
    r.set_defaults(fn=cmd_run)
    rr = sub.add_parser("rerun", help="render one engine again into an existing run, then report")
    rr.add_argument("run")
    rr.add_argument("--engines", default="rust")
    rr.add_argument("--no-build", action="store_true", help="use the binaries as they are")
    rr.set_defaults(fn=cmd_rerun)
    p = sub.add_parser("report", help="measure an existing run again and rewrite its report")
    p.add_argument("run")
    p.set_defaults(fn=cmd_report)
    args = ap.parse_args()
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
