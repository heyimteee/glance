#!/usr/bin/env python3
"""Per-interaction work-count budgets (#170): judge a session log against budgets.

This is the Python mirror of `crates/glance-gate/src/work_budget.rs` (same counters,
same budgets, same stability rules); the Rust suite and this CLI's tests pin the same
fixtures on both hosts. Budgets are not ADR 0006 ceilings.

Counters are derived from the real emitted lines:

- `key_transitions`: actual become-key transitions — `vp.jsonl` `event=focus_key`,
  else product `code=settings.focus key_window=1`, else the `stage=handover`
  fallback. The `stage=commit` diagnostic and the declined `stage=open` line never
  count: one shipped #155 first click emits both `settings.key` lines (commit, then
  handover) but one actual transition, so the strict `<= 1` budget passes shipped
  and fails the pre-#155 extra-transition shape.
- `level_changes`: `code=settings.level` lines (emitted only after a real setLevel:).
- `activation_requests`: `vp.jsonl` `event=activate_called` (the sanctioned close
  `yield_activation` never counts); no channel without an authoritative vp log.
- `presents`/`wakeups`: `presents=`/`wakes=` on the `GATE_COMPACT_PLAYING_EVIDENCE`
  or `GATE_COMPACT_PLAYING` gate line. Without such a line the idle budget fails
  closed (missing evidence) instead of passing on a default zero.
- `instructions`/`cpu_ms`: reported only, always — never fail a budget.

Run: scripts/vsession-work-budgets.py --log Glance.log [--vp vp.jsonl]
     [--evidence gate-evidence.txt] [--budget NAME]... [--phase whole|open]
With --phase whole (default) counts cover the whole log. With
--phase open only the Settings open phase counts: from the first gear
button_down in the vp log (by seq) to the first later button_down at a
different point (the body click); app.log lines slice by the vp
timestamps converted from CFAbsoluteTime (2001 epoch) to epoch-ms.
Phase mode refuses (64) when no gear button_down defines a window.
Prints JSON {counts, has_present_evidence, enforced, reported_only, passed,
failing_budgets, budgets}; exits 0 on pass, 1 on a budget failure, 64 on refusal
(missing/unknown input).
"""
import argparse
import json
import sys
from dataclasses import dataclass
from pathlib import Path

COUNTERS = (
    "key_transitions",
    "presents",
    "level_changes",
    "activation_requests",
    "wakeups",
    "instructions",
    "cpu_ms",
)
REPORTED_ONLY = ("instructions", "cpu_ms")

BUDGETS = [
    {
        "name": "settings_open_inactive",
        "limits": {"key_transitions": 0, "activation_requests": 0, "level_changes": 1},
    },
    {
        "name": "settings_first_click",
        "limits": {"key_transitions": 1, "activation_requests": 0, "level_changes": 1},
    },
    {
        "name": "idle_open_notch",
        "limits": {"presents": 0, "wakeups": 0},
    },
    {
        "name": "settings_close",
        "limits": {"activation_requests": 0, "key_transitions": 1},
    },
]


def budget_by_name(name):
    for budget in BUDGETS:
        if budget["name"] == name:
            return budget
    return None


@dataclass
class InteractionCounts:
    key_transitions: int = 0
    presents: int = 0
    level_changes: int = 0
    activation_requests: int = 0
    wakeups: int = 0
    instructions: int = 0
    cpu_ms: int = 0
    has_present_evidence: bool = False

    def get(self, counter):
        return getattr(self, counter)

    def as_dict(self):
        return {name: self.get(name) for name in COUNTERS}


def intrinsic_stability(counter):
    return "reported_only" if counter in REPORTED_ONLY else "enforced"


def classify_stability(idle, busy):
    """Total and deterministic: every counter is always classified.

    Reported-only counters stay reported-only even when idle == busy; an
    enforced-eligible counter is demoted exactly when idle and busy diverge.
    """
    report = {}
    for counter in COUNTERS:
        if intrinsic_stability(counter) == "reported_only":
            report[counter] = "reported_only"
        elif idle.get(counter) != busy.get(counter):
            report[counter] = "reported_only"
        else:
            report[counter] = "enforced"
    return report


def evaluate_budget(counts, budget, stability=None):
    if stability is None:
        stability = {name: intrinsic_stability(name) for name in COUNTERS}
    failures = []
    for counter, limit in budget["limits"].items():
        if stability[counter] == "reported_only":
            continue
        actual = counts.get(counter)
        missing = (
            counter in ("presents", "wakeups")
            and not counts.has_present_evidence
        )
        if missing or actual > limit:
            failures.append(
                {
                    "counter": counter,
                    "limit": limit,
                    "actual": actual,
                    "missing_evidence": bool(missing),
                }
            )
    reported_only = [
        name
        for name in COUNTERS
        if stability[name] == "reported_only"
        and (name in budget["limits"] or counts.get(name) > 0)
    ]
    return {
        "budget": budget["name"],
        "passed": not failures,
        "failures": failures,
        "reported_only": reported_only,
    }


def _field_value(line, key):
    prefix = f"{key}="
    for token in line.split():
        if token.startswith(prefix):
            return token[len(prefix):].strip('"')
    return None


def _has_code(line, code):
    return f"code={code}" in line.split()


def _parse_u64_field(line, key):
    value = _field_value(line, key)
    if value is None:
        return None
    try:
        return int(value)
    except ValueError:
        return None


def _parse_gate_compact(text):
    lines = [line.lstrip() for line in text.splitlines()]
    evidence = [l for l in lines if l.startswith("GATE_COMPACT_PLAYING_EVIDENCE")]
    plain = [l for l in lines if l.startswith("GATE_COMPACT_PLAYING ")]
    chosen = evidence[-1:] or plain[-1:]
    if not chosen:
        return None
    line = chosen[0]
    presents = _parse_u64_field(line, "presents")
    wakes = _parse_u64_field(line, "wakes")
    if presents is None or wakes is None:
        return None
    instructions = _parse_u64_field(line, "instructions") or 0
    cpu_ms = _parse_u64_field(line, "cpu_ms")
    if cpu_ms is None:
        try:
            seconds = float(_field_value(line, "seconds"))
            pct = float(_field_value(line, "idle_cpu_pct"))
            cpu_ms = int(round(pct * seconds * 10.0)) if pct >= 0 else 0
        except (TypeError, ValueError):
            cpu_ms = 0
    return {
        "presents": presents,
        "wakes": wakes,
        "instructions": instructions,
        "cpu_ms": cpu_ms,
    }


def _parse_vp(text):
    """(focus_key, activate_called, authoritative); malformed lines are ignored."""
    focus_key = 0
    activate_called = 0
    authoritative = False
    for line in text.splitlines():
        try:
            value = json.loads(line)
        except ValueError:
            continue
        if not isinstance(value, dict):
            continue
        event = value.get("event")
        if not isinstance(event, str):
            continue
        if event in ("focus_installed", "focus_key_declined", "focus_resign_key"):
            authoritative = True
        elif event == "focus_key":
            authoritative = True
            focus_key += 1
        elif event == "activate_called":
            authoritative = True
            activate_called += 1
    return focus_key, activate_called, authoritative


def parse_counts(glance_log, vp_log=None, evidence=None):
    """Mirror of the Rust parse_counts; see the module docstring for the rules."""
    lines = glance_log.splitlines()
    level_changes = sum(1 for l in lines if _has_code(l, "settings.level"))
    focus_become = sum(
        1
        for l in lines
        if _has_code(l, "settings.focus") and _field_value(l, "key_window") == "1"
    )
    handover = sum(
        1
        for l in lines
        if _has_code(l, "settings.key") and _field_value(l, "stage") == "handover"
    )
    focus_key, activate_called, authoritative = (0, 0, False)
    if vp_log is not None:
        focus_key, activate_called, authoritative = _parse_vp(vp_log)
    if authoritative:
        key_transitions, activation_requests = focus_key, activate_called
    elif focus_become > 0:
        key_transitions, activation_requests = focus_become, 0
    else:
        key_transitions, activation_requests = handover, 0

    gate = None
    if evidence is not None:
        gate = _parse_gate_compact(evidence)
    if gate is None:
        gate = _parse_gate_compact(glance_log)

    return InteractionCounts(
        key_transitions=key_transitions,
        presents=gate["presents"] if gate else 0,
        level_changes=level_changes,
        activation_requests=activation_requests,
        wakeups=gate["wakes"] if gate else 0,
        instructions=gate["instructions"] if gate else 0,
        cpu_ms=gate["cpu_ms"] if gate else 0,
        has_present_evidence=gate is not None,
    )


CF_REFERENCE_EPOCH_OFFSET = 978307200  # seconds from 1970 to 2001-01-01


def _cf_ts_to_epoch_ms(ts):
    return int((ts + CF_REFERENCE_EPOCH_OFFSET) * 1000)


def _parse_vp_events(text):
    events = []
    for line in text.splitlines():
        try:
            value = json.loads(line)
        except ValueError:
            continue
        if not isinstance(value, dict):
            continue
        seq, ts, event = value.get("seq"), value.get("ts"), value.get("event")
        if not isinstance(seq, int) or not isinstance(ts, (int, float)) \
                or not isinstance(event, str):
            continue
        events.append(
            {
                "seq": seq,
                "ts": float(ts),
                "event": event,
                "x": value.get("x") if isinstance(value.get("x"), (int, float)) else None,
                "y": value.get("y") if isinstance(value.get("y"), (int, float)) else None,
            }
        )
    return events


def parse_counts_open_phase(glance_log, vp_log=None, evidence=None):
    """Mirror of Rust parse_counts_open_phase; None when no gear
    button_down defines the open-phase window."""
    if vp_log is None:
        return None
    events = _parse_vp_events(vp_log)
    gear_index = next(
        (i for i, e in enumerate(events) if e["event"] == "button_down"), None
    )
    if gear_index is None:
        return None
    gear = events[gear_index]
    if gear["x"] is None or gear["y"] is None:
        return None
    end_seq = None
    end_ts_ms = None
    for event in events[gear_index + 1:]:
        if event["event"] != "button_down":
            continue
        if event["x"] is None or event["y"] is None:
            continue
        if event["x"] != gear["x"] or event["y"] != gear["y"]:
            end_seq = event["seq"]
            end_ts_ms = _cf_ts_to_epoch_ms(event["ts"])
            break
    gear_ts_ms = _cf_ts_to_epoch_ms(gear["ts"])

    def in_phase_seq(seq):
        return seq >= gear["seq"] and (end_seq is None or seq < end_seq)

    def in_phase_line(line):
        raw = _field_value(line, "t")
        if raw is None:
            return False
        try:
            t = int(raw)
        except ValueError:
            return False
        return t >= gear_ts_ms and (end_ts_ms is None or t < end_ts_ms)

    lines = glance_log.splitlines()
    level_changes = sum(
        1 for l in lines if in_phase_line(l) and _has_code(l, "settings.level")
    )
    focus_become = sum(
        1
        for l in lines
        if in_phase_line(l)
        and _has_code(l, "settings.focus")
        and _field_value(l, "key_window") == "1"
    )
    handover = sum(
        1
        for l in lines
        if in_phase_line(l)
        and _has_code(l, "settings.key")
        and _field_value(l, "stage") == "handover"
    )

    _, _, authoritative = _parse_vp(vp_log)
    if authoritative:
        key_transitions = sum(
            1
            for e in events
            if e["event"] == "focus_key" and in_phase_seq(e["seq"])
        )
        activation_requests = sum(
            1
            for e in events
            if e["event"] == "activate_called" and in_phase_seq(e["seq"])
        )
    elif focus_become > 0:
        key_transitions, activation_requests = focus_become, 0
    else:
        key_transitions, activation_requests = handover, 0

    gate = None
    if evidence is not None:
        gate = _parse_gate_compact(evidence)
    if gate is None:
        gate = _parse_gate_compact(glance_log)

    return InteractionCounts(
        key_transitions=key_transitions,
        presents=gate["presents"] if gate else 0,
        level_changes=level_changes,
        activation_requests=activation_requests,
        wakeups=gate["wakes"] if gate else 0,
        instructions=gate["instructions"] if gate else 0,
        cpu_ms=gate["cpu_ms"] if gate else 0,
        has_present_evidence=gate is not None,
    )


def read_inputs(paths):
    texts = {}
    for label, path in paths.items():
        if path is None:
            texts[label] = None
            continue
        try:
            texts[label] = Path(path).read_text(encoding="utf-8", errors="ignore")
        except OSError as exc:
            print(
                f"work budgets refused: cannot read {label} {path}: {exc.strerror or exc}",
                file=sys.stderr,
            )
            return None
    return texts


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--log", required=True, help="the session Glance.log / app.log")
    parser.add_argument("--vp", help="the session vp.jsonl (dylib structured log)")
    parser.add_argument(
        "--evidence",
        help="text holding a GATE_COMPACT_PLAYING_EVIDENCE line (optional)",
    )
    parser.add_argument(
        "--budget",
        action="append",
        default=[],
        help="budget to evaluate (repeatable; default: every built-in budget)",
    )
    parser.add_argument(
        "--phase",
        choices=["whole", "open"],
        default="whole",
        help="whole-log counts (default) or the gear-to-body-click open phase",
    )
    args = parser.parse_args()

    budgets = []
    for name in args.budget or [budget["name"] for budget in BUDGETS]:
        budget = budget_by_name(name)
        if budget is None:
            print(f"work budgets refused: unknown budget: {name}", file=sys.stderr)
            return 64
        budgets.append(budget)

    texts = read_inputs(
        {"--log": args.log, "--vp": args.vp, "--evidence": args.evidence}
    )
    if texts is None:
        return 64

    if args.phase == "open":
        counts = parse_counts_open_phase(
            texts["--log"], texts["--vp"], texts["--evidence"]
        )
        if counts is None:
            print(
                "work budgets refused: --phase open needs a gear button_down "
                "in the vp log (no open-phase window is defined)",
                file=sys.stderr,
            )
            return 64
    else:
        counts = parse_counts(texts["--log"], texts["--vp"], texts["--evidence"])
    verdicts = {budget["name"]: evaluate_budget(counts, budget) for budget in budgets}
    failing = [name for name, verdict in verdicts.items() if not verdict["passed"]]
    counts_dict = counts.as_dict()
    payload = {
        "phase": args.phase,
        "counts": counts_dict,
        "has_present_evidence": counts.has_present_evidence,
        "enforced": {
            name: counts_dict[name]
            for name in COUNTERS
            if name not in REPORTED_ONLY
        },
        "reported_only": {
            name: counts_dict[name] for name in REPORTED_ONLY
        },
        "passed": not failing,
        "failing_budgets": failing,
        "budgets": verdicts,
    }
    print(json.dumps(payload, indent=2, sort_keys=True))
    return 0 if not failing else 1


if __name__ == "__main__":
    sys.exit(main())
