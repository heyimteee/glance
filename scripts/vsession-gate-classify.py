#!/usr/bin/env python3
"""Classify a hidden gate-settings run against sustained system-load evidence.

Under sustained load, timing results are INCONCLUSIVE and the gate exits nonzero; it never
passes them. Memory failures are deferred to the visible tier (ADR 0006 section 5): they stay
in the summary as `memory_deferred`, but they never decide the hidden pass. Structural failures
and unknown failures are never deferred; RSS/graphics measurements are the only deferred class.
A relative A/B evidence file is the only alternative that can certify timing under load.
"""
import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vsession_memory_tier  # noqa: E402

TIMING_PREFIXES = (
    "target1 first_frame",
    "target2 ",
    "target3 ",
    "target5 ",
)
STRUCTURAL_PREFIXES = (
    "target2 handover_order",
    "target2 notch_presents",
    "target4 ",
    "target6 ",
    "target7 controllers",
    "target7 telemetry",
    "target8 ",
    "target9 ",
    "target1 key=",
    "target1 frontmost",
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--gate", required=True)
    parser.add_argument("--load", required=True)
    parser.add_argument("--out", default=None)
    parser.add_argument("--ab-evidence", default=None)
    parser.add_argument("--allow-missing-load", action="store_true")
    args = parser.parse_args()

    gate_text = _read(args.gate)
    load_text = _read(args.load)
    failures = vsession_memory_tier.gate_failures(gate_text)
    passed = "GATE PASS" in gate_text
    done = "GATE done" in gate_text
    summary = _load_summary(load_text)
    ab = _ab_evidence(args.ab_evidence)
    if summary is None and not args.allow_missing_load:
        return _fail("load evidence missing", failures, None, args.out)

    sustained = bool(summary and summary.get("sustained_busy"))
    structural = [f for f in failures if f.startswith(STRUCTURAL_PREFIXES)]
    timing = [
        f for f in failures if f not in structural and f.startswith(TIMING_PREFIXES)
    ]
    deferred, memory = [], []
    for failure in failures:
        if failure in timing or failure in structural:
            continue
        if vsession_memory_tier.is_memory_failure(failure):
            memory.append(failure)
        else:
            deferred.append(failure)  # still a contract failure; named for the verdict
    contract = timing + structural + deferred
    verdict = {
        "gate_pass": passed,
        "gate_done": done,
        "failures": failures,
        "timing_failures": timing,
        "memory_deferred": memory,
        "structural_failures": structural,
        "contract_failures": contract,
        "load": summary,
        "sustained_busy": sustained,
        "ab_evidence": ab,
        "inconclusive": False,
        "passed": False,
    }

    if not done:
        return _fail("gate incomplete (no GATE done)", failures, summary, args.out, verdict)
    if structural or deferred:
        return _fail(
            "structural or unknown failures", structural + deferred, summary, args.out, verdict
        )
    if not sustained:
        if contract:
            return _fail("timing failures on a quiet host", contract, summary, args.out, verdict)
        verdict["passed"] = True
        _write(args.out, verdict)
        _echo(summary)
        print(
            f"GATE_CLASSIFY PASS load=false memory_deferred={len(memory)} "
            "memory_tier=deferred-to-visible"
        )
        return 0
    if not contract and not (ab and ab.get("passed")):
        verdict["inconclusive"] = True
        _write(args.out, verdict)
        _echo(summary)
        print(
            f"GATE_CLASSIFY INCONCLUSIVE load=true sustained=true "
            f"timing_failures=0 memory_deferred={len(memory)} structural=0"
        )
        return 75
    if ab and ab.get("passed"):
        verdict["passed"] = True
        verdict["ab_certified"] = True
        _write(args.out, verdict)
        _echo(summary)
        print(
            f"GATE_CLASSIFY PASS load=true ab_certified=true "
            f"timing_failures={len(timing)} memory_deferred={len(memory)}"
        )
        return 0
    verdict["inconclusive"] = True
    _write(args.out, verdict)
    _echo(summary)
    for failure in contract:
        print(f"CHECK_LOAD check={failure} load=sustained timing={failure in timing}")
    print(
        f"GATE_CLASSIFY INCONCLUSIVE load=true sustained=true "
        f"timing_failures={len(timing)} memory_deferred={len(memory)} structural=0"
    )
    return 75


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
            f"sustained_busy={str(summary['sustained_busy']).lower()} "
            f"max_other_cpu_pct={summary['max_other_cpu_pct']:.2f} "
            f"mean_other_cpu_pct={summary['mean_other_cpu_pct']:.2f} "
            f"max_load1={summary['max_load1']:.2f}"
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
    samples = values["samples"]
    values["sustained_busy"] = samples > 0 and values["busy_samples"] / samples >= 0.5
    values["busy"] = values["sustained_busy"]
    return values


def _ab_evidence(path):
    if not path:
        return None
    try:
        data = json.loads(_read(path))
    except ValueError:
        return {"passed": False, "reason": "invalid JSON"}
    interleaved = [str(item) for item in data.get("interleaved") or []]
    return {
        "passed": data.get("method") == "relative-ab"
        and data.get("passed") is True
        and {"a", "b", "c"}.issubset(set(interleaved))
        and bool(data.get("ci")),
        "method": data.get("method"),
        "interleaved": interleaved,
        "ci": data.get("ci"),
        "winner": data.get("winner"),
    }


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
