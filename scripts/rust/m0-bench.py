#!/usr/bin/env python3
"""Milestone 0 measurements for the Rust rewrite (docs/RUST-REWRITE-PLAN.md, M0 pass).

Runs the app's built-in benchmarks and, for frame pacing, the toolkit
comparison's GPUI host (spikes/surface-host) on the same display,
interleaved, so slow drift (thermals, other apps) spreads over both.

    python3 scripts/rust/m0-bench.py startup --reps 5
    python3 scripts/rust/m0-bench.py idle --seconds 10
    python3 scripts/rust/m0-bench.py pacing --seconds 60 --reps 2

Results go to build/m0-results/<kind>-<time>.jsonl; a summary is printed.
Builds are not made here: run `cargo build --release -p mirume-app` first.
"""
import argparse
import json
import os
import statistics
import subprocess
import sys
import time

ROOT = os.path.realpath(os.path.join(os.path.dirname(__file__), "..", ".."))
APP = os.path.join(ROOT, "build/target/release/mirume")
GPUI = os.path.join(ROOT, "build/spike-target/release/host-gpui")
OUT = os.path.join(ROOT, "build/m0-results")
STAMP = time.strftime("%Y%m%d-%H%M%S")


def run(cmd, log_path, timeout, env=None):
    """Runs one process; returns (RESULT dict, seconds until 'window_number', exit code)."""
    started = time.time()
    window_s = None
    with open(log_path, "w") as log:
        proc = subprocess.Popen(cmd, stdout=log, stderr=subprocess.STDOUT, env={**os.environ, **(env or {})})
        while proc.poll() is None:
            if window_s is None:
                with open(log_path) as f:
                    if "window_number" in f.read():
                        window_s = time.time() - started
            if time.time() - started > timeout:
                proc.kill()
                break
            time.sleep(0.005)
    result = None
    with open(log_path) as f:
        for line in f:
            if line.startswith("RESULT "):
                result = json.loads(line[len("RESULT "):])
    return result, window_s, proc.returncode


def write(kind, row):
    os.makedirs(OUT, exist_ok=True)
    with open(os.path.join(OUT, f"{kind}-{STAMP}.jsonl"), "a") as f:
        f.write(json.dumps(row) + "\n")


def startup(a):
    rows = []
    for rep in range(a.reps):
        r, window_s, code = run([APP, "--bench", "startup", "--screen", "hdr"], os.path.join(OUT, f"startup-r{rep}.log"), 20)
        first = r and r.get("first_present_ms")
        rows.append((window_s, first))
        write("startup", {"rep": rep, "window_s": window_s, "first_present_ms": first, "exit": code})
        print(f"startup r{rep}: window shown {window_s and round(window_s * 1000)} ms after spawn, "
              f"first present {first} ms after main()", flush=True)
        time.sleep(1.0)
    ws = [w for w, _ in rows if w]
    fp = [f for _, f in rows if f]
    if ws:
        print(f"median: window {statistics.median(ws) * 1000:.0f} ms (spawn → window_number), "
              f"first present {statistics.median(fp):.0f} ms (main → present)")


def idle(a):
    for rep in range(a.reps):
        for label, extra in [("empty", []), ("library", ["--open", os.path.join(ROOT, "build/m0-library")])]:
            cmd = [APP, "--bench", "idle", "--seconds", str(a.seconds), "--warmup", "3", "--screen", "hdr"] + extra
            r, _, code = run(cmd, os.path.join(OUT, f"idle-{label}-r{rep}.log"), a.seconds + 20)
            write("idle", {"rep": rep, "window": label, "exit": code, "result": r})
            r = r or {}
            print(f"idle {label:8} r{rep}: presents {r.get('presents')} chrome frames {r.get('chrome_frames')} "
                  f"process CPU {r.get('process_cpu_pct')} %", flush=True)
            time.sleep(1.0)


def pacing(a):
    # (label, command): the app with still and animated chrome, and the GPUI host
    # in the comparison's matching scenarios (surface-still, surface-light).
    common = ["--seconds", str(a.seconds), "--warmup", str(a.warmup), "--screen", "hdr"]
    runs = [
        ("mirume-still", [APP, "--bench", "pacing"] + common),
        *([("mirume-still-nochrome", [APP, "--bench", "pacing"] + common, {"MIRUME_DIAG_NO_CHROME_PASS": "1"})] if a.diag else []),
        ("gpui-still", [GPUI, "--still-chrome"] + common),
        ("mirume-anim", [APP, "--bench", "pacing", "--chrome", "anim"] + common),
        ("gpui-anim", [GPUI] + common),
    ]
    if not os.path.exists(GPUI):
        print(f"no GPUI host at {GPUI}; build spikes/surface-host first", file=sys.stderr)
        runs = [r for r in runs if not r[0].startswith("gpui")]
    summary = {}
    for rep in range(a.reps):
        for label, cmd, *env in runs:
            r, _, code = run(cmd, os.path.join(OUT, f"pacing-{label}-r{rep}.log"), a.seconds + a.warmup + 30, env[0] if env else None)
            write("pacing", {"rep": rep, "run": label, "exit": code, "result": r})
            r = r or {}
            # The app nests the surface stats under "frames"; the spike host is flat.
            frames = r["frames"] if isinstance(r.get("frames"), dict) else r
            late = frames.get("late_frames")
            fps = frames.get("fps")
            p99 = (frames.get("interval_ms") or {}).get("p99")
            chrome_ms = r.get("chrome_ms") or r.get("chrome_cpu_ms") or {}
            summary.setdefault(label, []).append((late, fps, p99))
            print(f"pacing {label:22} r{rep}: surface {fps} fps, late {late}, interval p99 {p99} ms, "
                  f"chrome {r.get('chrome_fps')} fps at p50 {chrome_ms.get('p50')} / p99 {chrome_ms.get('p99')} ms, "
                  f"CPU {r.get('process_cpu_pct')} %", flush=True)
            time.sleep(2.0)
    print("\nper run, late frames / interval p99 ms (lower is better):")
    for label, vals in summary.items():
        print(f"  {label:22} " + ", ".join(f"{v[0]} / {v[2]}" for v in vals))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("kind", choices=["startup", "idle", "pacing"])
    ap.add_argument("--reps", type=int, default=3)
    ap.add_argument("--seconds", type=float, default=60)
    ap.add_argument("--warmup", type=float, default=3)
    ap.add_argument("--diag", action="store_true", help="pacing: add a run without the chrome pass")
    a = ap.parse_args()
    os.makedirs(OUT, exist_ok=True)
    {"startup": startup, "idle": idle, "pacing": pacing}[a.kind](a)


if __name__ == "__main__":
    main()
