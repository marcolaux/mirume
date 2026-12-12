#!/usr/bin/env python3
"""Summarises run-matrix.py output: median over repetitions per scenario and host.

    python3 summarise.py ../../build/spike-results/toolkit/final/matrix.jsonl
"""
import json
import statistics
import sys
from collections import defaultdict


def med(values):
    values = [v for v in values if isinstance(v, (int, float))]
    return statistics.median(values) if values else None


def fmt(v, digits=1):
    return "–" if v is None else f"{v:.{digits}f}"


def main(path):
    rows = defaultdict(list)
    baseline = None
    for line in open(path):
        d = json.loads(line)
        if "gpu_baseline_pct" in d:
            baseline = d["gpu_baseline_pct"]
            continue
        if d.get("result"):
            rows[(d["scenario"], d["host"])].append(d)
    print(f"GPU utilisation baseline (system, nothing of ours): {fmt(baseline)} %\n")
    scenarios = []
    for s, _ in rows:
        if s not in scenarios:
            scenarios.append(s)
    for s in scenarios:
        print(f"## {s}\n")
        print("| Host | runs | Chrome fps | Main CPU % | Main ms / chrome frame | Process CPU % | GPU % | "
              "Surface fps | Late frames | Footprint MB | Window s |")
        print("|---|---|---|---|---|---|---|---|---|---|---|")
        for (scen, host), runs in rows.items():
            if scen != s:
                continue
            r = [x["result"] for x in runs]
            chrome = med([x.get("chrome_fps") for x in r])
            main = med([x.get("main_cpu_pct") for x in r])
            per_frame = None
            if chrome and chrome > 1 and main is not None:
                per_frame = med([x["main_cpu_pct"] * 10 / x["chrome_fps"] for x in r
                                 if x.get("chrome_fps") and x["chrome_fps"] > 1])
            print(f"| {host} | {len(r)} | {fmt(chrome)} | {fmt(main, 2)} | {fmt(per_frame, 2)} | "
                  f"{fmt(med([x.get('process_cpu_pct') for x in r]))} | {fmt(med([x.get('gpu_util_pct') for x in r]))} | "
                  f"{fmt(med([x.get('fps') for x in r]))} | {fmt(med([x.get('late_frames') for x in r]), 0)} | "
                  f"{fmt(med([x.get('footprint_mb') for x in r]), 0)} | {fmt(med([x.get('window_s') for x in runs]), 2)} |")
        print()


if __name__ == "__main__":
    main(sys.argv[1])
