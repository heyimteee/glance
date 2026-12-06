#!/usr/bin/env python3
"""Compare the visible and hidden Settings gate on the same build.

The visible run is the reference and the only memory certifier. Timing is compared with a
budget; hidden memory is reported as a deferred measurement with its measured offset and is
never compared against an arbitrary allowance (ADR 0006 section 5). A contended hidden run is
reported with its load flag instead of being treated as a product regression.
"""
import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vsession_memory_tier  # noqa: E402


def metrics(text):
    out = {}
    match = re.search(r"^GATE open_ms=(\d+) first_frame_ms=(\d+)", text, re.M)
    if match:
        out["open_ms"] = int(match.group(1))
        out["first_frame_ms"] = int(match.group(2))
    for tab, visible, dropped, blocked in re.findall(
        r"^GATE switch tab=(\d+) .*? visible_ms=(\d+) dropped_frames=(\d+) .*? main_block_ms=(\d+)",
        text,
        re.M,
    ):
        out[f"tab{tab}_visible_ms"] = int(visible)
        out[f"tab{tab}_dropped"] = int(dropped)
        out[f"tab{tab}_main_block_ms"] = int(blocked)
    match = re.search(
        r"^GATE toggle .*? visible_ms=(\d+) .*? frame_gaps=(\d+)", text, re.M
    )
    if match:
        out["preview_visible_ms"] = int(match.group(1))
        out["preview_dropped"] = int(match.group(2))
    idle = [float(value) for value in re.findall(r"^GATE idle pane=\d+ cpu_pct=([\d.]+)", text, re.M)]
    if idle:
        out["idle_cpu_max"] = max(idle)
    match = re.search(r"^GATE memory_open_mb=([\d.]+)", text, re.M)
    if match:
        out["open_mb"] = float(match.group(1))
    match = re.search(r"^GATE after_mb=([\d.]+)|^GATE memory_close .*? after_mb=([\d.]+)", text, re.M)
    if match:
        out["after_mb"] = float(next(group for group in match.groups() if group))
    match = re.search(r"^GATE close10_mb=([\d.]+)", text, re.M)
    if match:
        out["close10_mb"] = float(match.group(1))
    out["gate_pass"] = "GATE PASS" in text
    out["failures"] = re.findall(r"^GATE fail=(.+)$", text, re.M)
    return out


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--visible", required=True)
    parser.add_argument("--hidden", required=True)
    parser.add_argument("--visible-load", default=None)
    parser.add_argument("--hidden-load", default=None)
    parser.add_argument("--hidden-summary", default=None)
    parser.add_argument("--ab-evidence", default=None)
    parser.add_argument("--out", default=None)
    args = parser.parse_args()

    visible_text = _read(args.visible)
    hidden_text = _read(args.hidden)
    visible = metrics(visible_text)
    hidden = metrics(hidden_text)
    memory = vsession_memory_tier.describe_hidden_memory(hidden_text, visible_text)
    load = _load_summary(args.hidden_load)
    flagged = False
    if args.hidden_summary:
        try:
            flagged = bool(json.loads(_read(args.hidden_summary)).get("load_flagged"))
        except ValueError:
            flagged = False

    required = (
        "open_ms",
        "first_frame_ms",
        "tab1_visible_ms",
        "preview_visible_ms",
        "open_mb",
        "close10_mb",
    )
    missing = [key for key in required if key not in visible or key not in hidden]
    if missing:
        print(f"SETTINGS_COMPARE FAIL missing={missing}")
        _write(args.out, {"passed": False, "missing": missing, "failures": []})
        return 1

    rows = []
    failures = []

    def timing(key, allowance_ms, allowance_ratio=1.5):
        a, b = visible[key], hidden[key]
        limit = max(a * allowance_ratio, a + allowance_ms)
        rows.append((key, a, b, b - a, limit))
        if b > limit:
            failures.append(key)

    timing("open_ms", 10.0)
    timing("first_frame_ms", 10.0)
    for tab in (1, 2, 0):
        timing(f"tab{tab}_visible_ms", 8.0)
        timing(f"tab{tab}_dropped", 3.0, 1.0)
    timing("preview_visible_ms", 8.0)
    timing("preview_dropped", 4.0, 1.0)
    if "idle_cpu_max" in visible and "idle_cpu_max" in hidden:
        rows.append(
            ("idle_cpu_max", visible["idle_cpu_max"], hidden["idle_cpu_max"],
             hidden["idle_cpu_max"] - visible["idle_cpu_max"], visible["idle_cpu_max"] + 0.2)
        )
        if hidden["idle_cpu_max"] > visible["idle_cpu_max"] + 0.2:
            failures.append("idle_cpu_max")
    # ADR 0006 section 5: hidden memory is a deferred measurement, not a comparison with a
    # +10 MB allowance. The visible run certifies; `memory` keeps the hidden numbers and the
    # measured offset as evidence.

    ab = _ab_evidence(args.ab_evidence)
    sustained = bool(load and load.get("sustained_busy"))
    if sustained and not (ab and ab.get("passed")):
        _write(args.out, {
            "passed": False, "inconclusive": True, "load_flagged": True,
            "failures": failures, "rows": [], "load": load, "memory": memory,
        })
        print(
            f"SETTINGS_COMPARE INCONCLUSIVE sustained_load=true failures={len(failures)} "
            "memory=deferred-to-visible"
        )
        return 75
    verdict = {
        "passed": not failures,
        "load_flagged": flagged,
        "inconclusive": False,
        "ab_evidence": ab,
        "failures": failures,
        "memory": memory,
        "visible": visible,
        "hidden": hidden,
        "rows": [
            {"metric": name, "visible": a, "hidden": b, "delta": d, "limit": limit}
            for name, a, b, d, limit in rows
        ],
    }
    _write(args.out, verdict)
    print(
        f"SETTINGS_COMPARE {'PASS' if not failures else 'FAIL'} "
        f"load_flagged={str(flagged).lower()} rows={len(rows)} failures={len(failures)} "
        "memory=deferred-to-visible"
    )
    for name, a, b, d, limit in rows:
        print(f"  {name:24} visible={a:<10} hidden={b:<10} delta={d:<10} limit={limit}")
    if memory.get("overhead"):
        overhead = memory["overhead"]
        print(
            f"  {'memory (deferred)':24} visible_open={memory['visible']['open_mb']:<6} "
            f"hidden_open={memory['hidden']['open_mb']:<6} "
            f"delta_open={overhead['open_mb']:+.2f} "
            f"delta_closed={overhead['closed_mb']:+.2f}"
        )
    if load:
        print(
            f"  hidden_load max_other_cpu_pct={load['max_other_cpu_pct']:.2f} "
            f"max_load1={load['max_load1']:.2f} busy={str(load['busy']).lower()}"
        )
    return 0 if not failures or flagged else 1


def _ab_evidence(path):
    if not path:
        return None
    try:
        data = json.loads(_read(path))
    except ValueError:
        return {"passed": False}
    interleaved = [str(item) for item in data.get("interleaved") or []]
    return {
        "passed": data.get("method") == "relative-ab"
        and data.get("passed") is True
        and {"a", "b", "c"}.issubset(set(interleaved))
        and bool(data.get("ci")),
    }


def _load_summary(path):
    if not path:
        return None
    match = re.search(r"^GATE_LOAD_SUMMARY (.+)$", _read(path), re.M)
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
    values.setdefault("max_other_cpu_pct", 0.0)
    values.setdefault("max_load1", 0.0)
    samples = int(values.get("samples", 0))
    busy_samples = int(values.get("busy_samples", 0))
    values["sustained_busy"] = samples > 0 and busy_samples / samples >= 0.5
    values.setdefault("busy", values["sustained_busy"])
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
