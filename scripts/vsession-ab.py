#!/usr/bin/env python3
"""Interleaved RC vs preview2 A/B statistics.

Usage: vsession-ab.py --dir <run-dir> [--out result.json]
Reads rc-*.log and pv-*.log from the gate-settings hidden runner. Reports paired medians,
bootstrap 95% CI of the RC-preview difference, and a two-sided Mann-Whitney U p-value.
"""
import argparse
import glob
import json
import math
import os
import random
import re
import statistics

METRICS = {
    "open_ms": r"^GATE open_ms=(\d+)",
    "first_frame_ms": r"^GATE open_ms=\d+ first_frame_ms=(\d+)",
    "media_visible_ms": r"^GATE switch tab=1 .*? visible_ms=(\d+)",
    "media_dropped": r"^GATE switch tab=1 .*? dropped_frames=(\d+)",
    "media_main_block_ms": r"^GATE switch tab=1 .*? main_block_ms=(\d+)",
    "tab2_visible_ms": r"^GATE switch tab=2 .*? visible_ms=(\d+)",
    "tab2_dropped": r"^GATE switch tab=2 .*? dropped_frames=(\d+)",
    "preview_visible_ms": r"^GATE toggle .*? visible_ms=(\d+)",
    "preview_gaps": r"^GATE toggle .*? frame_gaps=(\d+)",
}


def parse(path):
    text = open(path, errors="ignore").read()
    out = {}
    for name, pattern in METRICS.items():
        match = re.search(pattern, text, re.M)
        if match:
            out[name] = float(match.group(1))
    return out


def bootstrap_ci(a, b, iterations=10000):
    diffs = [x - y for x, y in zip(a, b)]
    if not diffs:
        return [0.0, 0.0]
    rng = random.Random(20261205)
    means = []
    for _ in range(iterations):
        means.append(statistics.mean(rng.choice(diffs) for _ in diffs))
    means.sort()
    return [means[int(0.025 * iterations)], means[int(0.975 * iterations) - 1]]


def mann_whitney(a, b):
    values = [(value, 0) for value in a] + [(value, 1) for value in b]
    values.sort(key=lambda item: item[0])
    ranks = [0.0] * len(values)
    i = 0
    while i < len(values):
        j = i
        while j + 1 < len(values) and values[j + 1][0] == values[i][0]:
            j += 1
        rank = (i + j + 2) / 2.0
        for k in range(i, j + 1):
            ranks[k] = rank
        i = j + 1
    rank_a = sum(rank for rank, (_, group) in zip(ranks, values) if group == 0)
    rank_b = sum(rank for rank, (_, group) in zip(ranks, values) if group == 1)
    n1, n2 = len(a), len(b)
    u1 = rank_a - n1 * (n1 + 1) / 2.0
    u2 = rank_b - n2 * (n2 + 1) / 2.0
    u = min(u1, u2)
    mean = n1 * n2 / 2.0
    sd = math.sqrt(n1 * n2 * (n1 + n2 + 1) / 12.0)
    if sd == 0:
        return 1.0
    z = (u - mean + 0.5) / sd
    return max(0.0, min(1.0, 2.0 * (1.0 - 0.5 * (1.0 + math.erf(abs(z) / math.sqrt(2.0))))))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--dir", required=True)
    parser.add_argument("--out", default=None)
    args = parser.parse_args()
    rc = {}
    pv = {}
    for path in glob.glob(os.path.join(args.dir, "rc-*.log")):
        index = int(re.search(r"rc-(\d+)", path).group(1))
        rc[index] = parse(path)
    for path in glob.glob(os.path.join(args.dir, "pv-*.log")):
        index = int(re.search(r"pv-(\d+)", path).group(1))
        pv[index] = parse(path)
    pairs = sorted(set(rc) & set(pv))
    result = {"pairs": len(pairs), "metrics": {}}
    print(f"AB pairs={len(pairs)}")
    print(f"{'metric':24} {'rc_med':>8} {'pv_med':>8} {'delta':>8} {'ci95':>20} {'p':>8}")
    for name in METRICS:
        a = [rc[i][name] for i in pairs if name in rc[i]]
        b = [pv[i][name] for i in pairs if name in pv[i]]
        if len(a) < 3 or len(b) < 3:
            continue
        delta = statistics.median(a) - statistics.median(b)
        ci = bootstrap_ci(a, b)
        p = mann_whitney(a, b)
        result["metrics"][name] = {
            "rc_median": statistics.median(a),
            "pv_median": statistics.median(b),
            "delta_rc_minus_pv": delta,
            "ci95": ci,
            "mann_whitney_p": p,
            "rc": a,
            "pv": b,
        }
        print(
            f"{name:24} {statistics.median(a):8.2f} {statistics.median(b):8.2f} "
            f"{delta:8.2f} [{ci[0]:8.2f},{ci[1]:8.2f}] {p:8.4f}"
        )
    if args.out:
        with open(args.out, "w", encoding="utf-8") as handle:
            json.dump(result, handle, indent=2, sort_keys=True)
            handle.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
