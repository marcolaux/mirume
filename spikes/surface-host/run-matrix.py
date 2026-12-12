#!/usr/bin/env python3
"""Runs the toolkit comparison matrix for spikes/surface-host.

Each run launches one host, notes how long it takes until the host reports
its window, and keeps the host's RESULT line. Runs are interleaved by host so
that slow drift (thermals, other apps) spreads over all of them.

    python3 run-matrix.py --out ../../build/spike-results/toolkit --reps 2
"""
import argparse
import json
import os
import subprocess
import sys
import time

B = os.path.join(os.path.dirname(__file__), "../../build/spike-target/release")

SCENARIOS = [
    # name, extra flags, hosts
    ("idle", ["--no-surface", "--still-chrome"], ["gpui", "slint", "egui", "direct"]),
    ("light", ["--no-surface"], ["gpui", "slint", "egui", "egui60", "direct"]),
    ("heavy", ["--no-surface", "--heavy-chrome"], ["gpui", "slint", "egui", "egui60", "direct"]),
    ("surface-still", ["--still-chrome"], ["bare", "gpui", "slint", "egui", "direct"]),
    ("surface-light", [], ["gpui", "slint", "egui", "egui60", "direct"]),
    ("surface-heavy", ["--heavy-chrome"], ["gpui", "slint", "egui", "egui60", "direct"]),
]

# Host name -> (binary, extra flags).
HOSTS = {
    "bare": ("host-bare", []),
    "gpui": ("host-gpui", []),
    "slint": ("host-slint", []),
    "egui": ("host-egui", []),
    "egui60": ("host-egui", ["--chrome-fps", "60"]),
    "direct": ("host-egui-direct", []),
}


def gpu_baseline(seconds):
    samples = []
    end = time.time() + seconds
    while time.time() < end:
        out = subprocess.run(["ioreg", "-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"],
                             capture_output=True, text=True).stdout
        key = '"Device Utilization %"='
        at = out.find(key)
        if at >= 0:
            digits = ""
            for c in out[at + len(key):]:
                if not c.isdigit():
                    break
                digits += c
            samples.append(int(digits))
        time.sleep(0.5)
    return sum(samples) / len(samples) if samples else None


def run_one(host, flags, seconds, warmup, log_path):
    binary, host_flags = HOSTS[host]
    cmd = [os.path.join(B, binary), "--screen", "hdr", "--seconds", str(seconds),
           "--warmup", str(warmup)] + flags + host_flags
    started = time.time()
    window_s = None
    with open(log_path, "w") as log:
        proc = subprocess.Popen(cmd, stdout=log, stderr=subprocess.STDOUT)
        while proc.poll() is None:
            if window_s is None:
                with open(log_path) as f:
                    if "window_number" in f.read():
                        window_s = time.time() - started
            time.sleep(0.01)
    result = None
    with open(log_path) as f:
        for line in f:
            if line.startswith("RESULT "):
                result = json.loads(line[len("RESULT "):])
    return result, window_s, proc.returncode


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--reps", type=int, default=1)
    ap.add_argument("--seconds", type=float, default=10)
    ap.add_argument("--warmup", type=float, default=3)
    ap.add_argument("--only", default="")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    out_path = os.path.join(a.out, "matrix.jsonl")
    base = gpu_baseline(6)
    print(f"GPU utilisation with nothing of ours running: {base}%", flush=True)
    with open(out_path, "a") as out:
        out.write(json.dumps({"gpu_baseline_pct": base, "at": time.strftime("%Y-%m-%d %H:%M:%S")}) + "\n")
        for rep in range(a.reps):
            for name, flags, hosts in SCENARIOS:
                if a.only and name not in a.only.split(","):
                    continue
                for host in hosts:
                    log_path = os.path.join(a.out, f"{name}-{host}-r{rep}.log")
                    result, window_s, code = run_one(host, flags, a.seconds, a.warmup, log_path)
                    row = {"scenario": name, "host": host, "rep": rep, "exit": code,
                           "window_s": window_s, "result": result}
                    out.write(json.dumps(row) + "\n")
                    out.flush()
                    r = result or {}
                    print(f"{name:14} {host:6} r{rep} exit={code} window={window_s and round(window_s, 2)}s "
                          f"surface_fps={r.get('fps')} late={r.get('late_frames')} chrome_fps={r.get('chrome_fps')} "
                          f"main_cpu={r.get('main_cpu_pct')}% proc_cpu={r.get('process_cpu_pct')}% "
                          f"gpu={r.get('gpu_util_pct')}% mem={r.get('footprint_mb')}MB", flush=True)
                    time.sleep(1.5)


if __name__ == "__main__":
    sys.exit(main())
