#!/usr/bin/env python3
"""Measure the hidden-tier Settings memory overhead from paired hidden runs.

The hidden tier measures memory; it never certifies it (ADR 0006 section 5). This tool takes
two or more Settings gate logs from the SAME compiled app (`--app-sha256` records the hash; the
caller is responsible for it being the same binary) and reports the run-to-run spread. With a
same-build visible log it also reports the measured hidden-vs-visible offset per hidden run.

`certified` is always false: this is a measurement, not a release claim. The visible
calibration record remains the only memory certification.
"""
import argparse
import json
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vsession_memory_tier  # noqa: E402

METRICS = ("baseline_mb", "open_mb", "close10_mb")


def _read(path):
    return Path(path).read_text(encoding="utf-8", errors="ignore")


def _stats(values):
    values = [value for value in values if value is not None]
    if not values:
        return None
    return {
        "min": round(min(values), 2),
        "max": round(max(values), 2),
        "range": round(max(values) - min(values), 2),
        "mean": round(statistics.fmean(values), 2),
        "median": round(statistics.median(values), 2),
        "samples": len(values),
    }


def _offset_stats(runs, visible):
    stats = {}
    for name, metric in (
        ("baseline_mb", "baseline_mb"),
        ("open_mb", "open_mb"),
        ("closed_mb", "close10_mb"),
    ):
        deltas = [
            vsession_memory_tier._delta(run.get(metric), visible.get(metric)) for run in runs
        ]
        stats[name] = _stats(deltas)
    return stats


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--app-sha256", required=True)
    parser.add_argument("--hidden-log", action="append", default=[])
    parser.add_argument("--visible-log", default=None)
    parser.add_argument("--out", default=None)
    args = parser.parse_args()

    if len(args.hidden_log) < 2:
        print(
            "MEMORY_OVERHEAD refused: paired hidden runs require at least 2 --hidden-log files",
            file=sys.stderr,
        )
        return 2
    runs = [vsession_memory_tier.parse_memory(_read(path)) for path in args.hidden_log]
    for index, run in enumerate(runs, start=1):
        missing = [metric for metric in ("open_mb", "close10_mb") if run.get(metric) is None]
        if missing:
            print(
                f"MEMORY_OVERHEAD refused: hidden run {index} is missing {missing}",
                file=sys.stderr,
            )
            return 1

    visible = None
    if args.visible_log:
        visible = vsession_memory_tier.parse_memory(_read(args.visible_log))
        missing = [metric for metric in ("open_mb", "close10_mb") if visible.get(metric) is None]
        if missing:
            print(
                f"MEMORY_OVERHEAD refused: visible reference is missing {missing}",
                file=sys.stderr,
            )
            return 1

    payload = {
        "method": "paired-hidden-runs",
        "app_sha256": args.app_sha256,
        # A measurement is never a certification, even when every number looks clean.
        "certified": False,
        "note": "measurement only; the visible calibration record certifies memory; hidden never certifies",
        "runs": len(runs),
        "hidden": runs,
        "spread": {metric: _stats([run.get(metric) for run in runs]) for metric in METRICS},
        "visible": visible,
        "offset": _offset_stats(runs, visible) if visible else None,
    }

    print(
        f"MEMORY_OVERHEAD method=paired-hidden-runs app_sha256={args.app_sha256} "
        f"runs={len(runs)} certified=false"
    )
    for index, run in enumerate(runs, start=1):
        print(
            f"MEMORY_RUN index={index} baseline_mb={run['baseline_mb']} "
            f"open_mb={run['open_mb']} close10_mb={run['close10_mb']} "
            f"after_mb={run['after_mb']} open_graphics_mb={run['open_graphics_mb']}"
        )
    for metric in METRICS:
        stats = payload["spread"][metric]
        if stats:
            print(
                f"MEMORY_SPREAD metric={metric} min={stats['min']} max={stats['max']} "
                f"range={stats['range']} mean={stats['mean']} median={stats['median']} "
                f"samples={stats['samples']}"
            )
    if visible:
        print(
            f"MEMORY_VISIBLE_REFERENCE open_mb={visible['open_mb']} "
            f"close10_mb={visible['close10_mb']} baseline_mb={visible['baseline_mb']}"
        )
        for metric in ("open_mb", "closed_mb", "baseline_mb"):
            stats = payload["offset"][metric]
            if stats:
                print(
                    f"MEMORY_OFFSET metric={metric} min={stats['min']} max={stats['max']} "
                    f"range={stats['range']} mean={stats['mean']} samples={stats['samples']} "
                    "certified=false"
                )
    else:
        print("MEMORY_OFFSET unavailable=no-visible-reference")
    print(
        "MEMORY_CERTIFICATION certified=false "
        "note=visible-calibration-record-only hidden=deferred-to-visible"
    )

    if args.out:
        Path(args.out).write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
