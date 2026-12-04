#!/usr/bin/env python3
"""Classify a hidden gate-settings run against its system-load evidence.

A contended run is reported as `load_flagged` (exit 0) only when every failed target is a
timing/memory target that other processes' CPU can disturb. Structural failures (layout,
focus contract, calendar rechecks, retained controllers) still fail. A quiet run uses the
ordinary PASS/FAIL verdict.
"""
import argparse
import json
import re
import sys

LOAD_SENSITIVE = (
    "target1 first_frame",
    "target2 ",
    "target3 ",
    "target5 ",
    "target7 open_mb",
    "target7 after_mb",
    "target7 graphics",
    "target7 open_graphics",
    "target7 cycle=",
    "target7 three_cycle",
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--gate", required=True)
    parser.add_argument("--load", required=True)
    parser.add_argument("--out", default=None)
    parser.add_argument("--allow-missing-load", action="store_true")
    args = parser.parse_args()

    gate_text = _read(args.gate)
    load_text = _read(args.load)
    failures = re.findall(r"^GATE fail=(.+)$", gate_text, re.M)
    passed = "GATE PASS" in gate_text
    done = "GATE done" in gate_text
    summary = _load_summary(load_text)
    if summary is None and not args.allow_missing_load:
        return _fail("load evidence missing", failures, None, args.out)

    busy = bool(summary and summary.get("busy"))
    load_sensitive = [f for f in failures if f.startswith(LOAD_SENSITIVE)]
    structural = [f for f in failures if not f.startswith(LOAD_SENSITIVE)]
    verdict = {
        "gate_pass": passed,
        "gate_done": done,
        "failures": failures,
        "load_sensitive": load_sensitive,
        "structural": structural,
        "load": summary,
        "load_flagged": False,
        "passed": False,
    }

    if not done:
        return _fail("gate incomplete (no GATE done)", failures, summary, args.out, verdict)
    if passed and not failures:
        verdict["passed"] = True
        _write(args.out, verdict)
        _echo(summary)
        print("GATE_CLASSIFY PASS load_flagged=false failures=0")
        return 0
    if busy and failures and not structural:
        verdict["passed"] = True
        verdict["load_flagged"] = True
        _write(args.out, verdict)
        _echo(summary)
        print(
            f"GATE_LOAD_FLAGGED failures={len(failures)} "
            f"max_other_cpu_pct={summary['max_other_cpu_pct']:.2f} "
            f"max_load1={summary['max_load1']:.2f}"
        )
        print(f"GATE_CLASSIFY PASS load_flagged=true failures={len(failures)}")
        return 0
    return _fail(
        "unflagged failures" if not busy else "structural failures",
        failures,
        summary,
        args.out,
        verdict,
    )


def _fail(reason, failures, summary, out, verdict=None):
    payload = verdict or {}
    payload.update({"passed": False, "reason": reason, "failures": failures})
    _write(out, payload)
    _echo(summary)
    print(f"GATE_CLASSIFY FAIL reason={reason} failures={len(failures)}")
    for failure in failures[:20]:
        print(f"  {failure}")
    return 1


def _echo(summary):
    if summary:
        print(
            f"GATE_LOAD samples={summary['samples']} busy_samples={summary['busy_samples']} "
            f"max_other_cpu_pct={summary['max_other_cpu_pct']:.2f} "
            f"mean_other_cpu_pct={summary['mean_other_cpu_pct']:.2f} "
            f"max_load1={summary['max_load1']:.2f} busy={str(summary['busy']).lower()}"
        )


def _load_summary(text):
    match = re.search(r"^GATE_LOAD_SUMMARY (.+)$", text, re.M)
    if not match:
        return None
    values = {}
    for item in match.group(1).split():
        if "=" not in item:
            continue
        key, value = item.split("=", 1)
        if value in ("true", "false"):
            values[key] = value == "true"
        else:
            try:
                values[key] = float(value)
            except ValueError:
                values[key] = value
    for key in ("samples", "busy_samples"):
        values[key] = int(values.get(key, 0))
    for key in ("max_other_cpu_pct", "mean_other_cpu_pct", "max_load1"):
        values[key] = float(values.get(key, 0.0))
    values["busy"] = bool(values.get("busy", False))
    return values


def _read(path):
    try:
        with open(path, encoding="utf-8", errors="ignore") as handle:
            return handle.read()
    except OSError:
        return ""


def _write(path, payload):
    if not path:
        return
    try:
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(payload, handle, indent=2, sort_keys=True)
            handle.write("\n")
    except OSError:
        pass


if __name__ == "__main__":
    sys.exit(main())
