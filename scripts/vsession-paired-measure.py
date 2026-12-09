#!/usr/bin/env python3
"""#172 paired shorter-measurements proof harness: record and judge paired runs.

A paired run records, in the same run, today's readings next to the proposed
shorter ones: Settings memory at 6s next to 14s (open and close), and idle CPU
over 10s next to 30s for panes 0, 1, 2. This tool ONLY collects that evidence
and judges whether the shorter readings agree with today's method. It never
activates shorter measurements and never changes a ceiling: ADR 0006 (the
approved values live in release.toml) may be amended only with the user's
explicit yes, and a passing study is exactly the evidence put to the user
(`requires_user_yes_and_adr_0006` is true on every verdict). Any doubt --
missing or malformed data, a duplicate run_id, fewer than 20 pairs, fewer
than 3 visible pairs, a memory delta over 0.10 MB on any single pair, or a
CPU verdict flip on any pane of any pair -- keeps today's method.

Memory deltas are judged in exact decimal. The inputs are decimal MB readings
(the Settings gate prints them at two decimals), and binary float subtraction
misjudges the boundary (26.10 - 26.00 is 0.10000000000000142 in binary, which
would false-fail a true 0.10 MB delta). Decimal comparison through each
input's shortest round-trip representation makes 0.10 pass and
0.1000000001 fail, with no tolerance band.

Settings-log format parsed by `record` (real Settings-gate field names from
crates/glance-app/src/main.rs, with both durations disambiguated by the same
`seconds=` token the idle lines already carry):

- `GATE idle pane=<0|1|2> cpu_pct=<v> seconds=<10|30> ...` (today emits the
  30s line; fixtures already carry 10s lines)
- `GATE memory_open_mb=<v> ... seconds=<6|14>`
- `GATE memory_close ... after_mb=<v> ... seconds=<6|14>`
- `GATE_RANGE name=settings_open_mb|settings_closed_mb measured_mb=<v> ...`
  (ADR 0006 range rows; the measured value must equal the 14s reading, and
  the above-floor repeat of a row is accepted only when identical)
- a final `GATE done` line (the log ran to completion)

A log missing any paired reading is refused, never defaulted: today's
single-duration logs cannot be recorded as paired runs. The idle ceiling
recorded per pane is today's target5 ceiling (`pct > 0.1` fails).
"""
import argparse
import json
import math
import re
import subprocess
import sys
from collections import Counter
from datetime import datetime, timezone
from decimal import Decimal, InvalidOperation
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

MIN_PAIRED_RUNS = 20
MIN_VISIBLE_PAIRS = 3
MAX_MEMORY_DELTA_MB = Decimal("0.10")
IDLE_CPU_CEILING_PCT = 0.1

TOP_KEYS = {"run_id", "tier", "commit", "timestamp_utc", "memory_pair", "idle_cpu_pairs"}
MEMORY_KEYS = {"open_6s_mb", "open_14s_mb", "close_6s_mb", "close_14s_mb"}
IDLE_KEYS = {"pane_id", "cpu_10s_pct", "cpu_30s_pct", "ceiling_pct"}


class Refusal(Exception):
    """A named refusal: the record/line is refused, never defaulted or passed."""


def dec(value):
    """Exact decimal for a JSON number via its shortest round-trip form."""
    return Decimal(str(value))


def plain_decimal(value):
    return format(value, "f")


def valid_timestamp(text):
    match = re.fullmatch(
        r"(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(\.\d+)?(Z|[+-]\d{2}:\d{2})",
        text,
    )
    if not match:
        return False
    year, month, day, hour, minute, second = (int(match.group(i)) for i in range(1, 7))
    if not 1 <= month <= 12 or hour > 23 or minute > 59 or second > 59:
        return False
    leap = year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)
    days = [31, 29 if leap else 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1]
    if day == 0 or day > days:
        return False
    zone = match.group(8)
    if zone != "Z":
        off_hour, off_minute = int(zone[1:3]), int(zone[4:6])
        if off_hour > 23 or off_minute > 59:
            return False
    return True


def check_number(field, value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise Refusal(f"{field} must be a number, got {value!r}")
    if not math.isfinite(value):
        raise Refusal(f"{field} must be finite, got {value!r}")
    if value < 0:
        raise Refusal(f"{field} must be non-negative, got {value!r}")


def check_keys(obj, expected, where):
    unknown = sorted(set(obj) - expected)
    missing = sorted(expected - set(obj))
    if unknown:
        raise Refusal(f"{where} has unknown fields {unknown}")
    if missing:
        raise Refusal(f"{where} is missing fields {missing}")


def validate_record(record):
    if not isinstance(record, dict):
        raise Refusal(f"record must be a JSON object, got {type(record).__name__}")
    check_keys(record, TOP_KEYS, "record")
    run_id = record["run_id"]
    if not isinstance(run_id, str) or not run_id.strip():
        raise Refusal("run_id must be a non-empty string")
    if not isinstance(record["commit"], str) or not record["commit"].strip():
        raise Refusal(f"run_id={run_id} commit must be a non-empty string")
    if not isinstance(record["timestamp_utc"], str) or not valid_timestamp(
        record["timestamp_utc"]
    ):
        raise Refusal(
            f"run_id={run_id} timestamp_utc must be an ISO-8601 UTC timestamp, "
            f"got {record['timestamp_utc']!r}"
        )
    if record["tier"] not in ("hidden", "visible"):
        raise Refusal(
            f'run_id={run_id} tier must be "hidden" or "visible", got {record["tier"]!r}'
        )
    memory = record["memory_pair"]
    if not isinstance(memory, dict):
        raise Refusal(f"run_id={run_id} memory_pair must be an object")
    check_keys(memory, MEMORY_KEYS, f"run_id={run_id} memory_pair")
    for field in sorted(MEMORY_KEYS):
        check_number(f"memory_pair.{field}", memory[field])
    idle = record["idle_cpu_pairs"]
    if not isinstance(idle, list):
        raise Refusal(f"run_id={run_id} idle_cpu_pairs must be an array")
    pane_ids = []
    for pair in idle:
        if not isinstance(pair, dict):
            raise Refusal(f"run_id={run_id} idle_cpu_pairs entries must be objects")
        check_keys(pair, IDLE_KEYS, f"run_id={run_id} idle_cpu_pair")
        pane = pair["pane_id"]
        if isinstance(pane, bool) or not isinstance(pane, int):
            raise Refusal(f"run_id={run_id} pane_id must be an integer, got {pane!r}")
        pane_ids.append(pane)
        check_number(f"pane={pane} cpu_10s_pct", pair["cpu_10s_pct"])
        check_number(f"pane={pane} cpu_30s_pct", pair["cpu_30s_pct"])
        check_number(f"pane={pane} ceiling_pct", pair["ceiling_pct"])
    if sorted(pane_ids) != [0, 1, 2]:
        raise Refusal(
            f"run_id={run_id} idle_cpu_pairs must contain panes 0, 1 and 2 "
            f"exactly once, got {sorted(pane_ids)}"
        )
    return record


def _no_duplicate_keys(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON key {key!r}")
        obj[key] = value
    return obj


def _reject_constant(name):
    raise ValueError(f"non-finite JSON number {name!r} is refused")


def parse_jsonl(text):
    records = []
    for number, line in enumerate(text.splitlines(), start=1):
        if not line.strip():
            raise Refusal(f"line {number}: blank line in paired JSONL")
        try:
            value = json.loads(
                line,
                parse_constant=_reject_constant,
                object_pairs_hook=_no_duplicate_keys,
            )
        except (ValueError, json.JSONDecodeError) as error:
            raise Refusal(f"line {number}: malformed JSON: {error}") from error
        try:
            records.append(validate_record(value))
        except Refusal as error:
            raise Refusal(f"line {number}: {error}") from error
    return records


def empty_summary():
    return {
        "total_pairs": 0,
        "hidden_pairs": 0,
        "visible_pairs": 0,
        "max_open_delta_mb": 0.0,
        "max_close_delta_mb": 0.0,
        "cpu_verdict_mismatches": 0,
        "requires_user_yes_and_adr_0006": True,
    }


def evaluate(records):
    summary = empty_summary()
    reasons = []
    visible = sum(1 for record in records if record["tier"] == "visible")
    summary["total_pairs"] = len(records)
    summary["visible_pairs"] = visible
    summary["hidden_pairs"] = len(records) - visible
    if len(records) < MIN_PAIRED_RUNS:
        reasons.append(
            f"insufficient_pairs: total_pairs={len(records)} < {MIN_PAIRED_RUNS}"
        )
    if visible < MIN_VISIBLE_PAIRS:
        reasons.append(
            f"insufficient_visible_pairs: visible_pairs={visible} < {MIN_VISIBLE_PAIRS}"
        )
    for run_id, count in sorted(Counter(r["run_id"] for r in records).items()):
        if count > 1:
            reasons.append(f"duplicate_run_id: run_id={run_id} appears {count} times")

    max_open = Decimal("0")
    max_close = Decimal("0")
    mismatches = 0
    for record in records:
        memory = record["memory_pair"]
        for label, short_key, long_key in (
            ("open", "open_6s_mb", "open_14s_mb"),
            ("close", "close_6s_mb", "close_14s_mb"),
        ):
            delta = abs(dec(memory[short_key]) - dec(memory[long_key]))
            if label == "open":
                max_open = max(max_open, delta)
            else:
                max_close = max(max_close, delta)
            if delta > MAX_MEMORY_DELTA_MB:
                reasons.append(
                    f"memory_delta_exceeded: run_id={record['run_id']} {label} "
                    f"delta_mb={plain_decimal(delta)} > 0.10"
                )
        for pair in record["idle_cpu_pairs"]:
            ceiling = dec(pair["ceiling_pct"])
            short_passes = dec(pair["cpu_10s_pct"]) <= ceiling
            long_passes = dec(pair["cpu_30s_pct"]) <= ceiling
            if short_passes != long_passes:
                mismatches += 1
                reasons.append(
                    f"cpu_verdict_mismatch: run_id={record['run_id']} pane={pair['pane_id']} "
                    f"cpu_10s_pct={plain_decimal(dec(pair['cpu_10s_pct']))} "
                    f"cpu_30s_pct={plain_decimal(dec(pair['cpu_30s_pct']))} "
                    f"ceiling_pct={plain_decimal(ceiling)}"
                )
    summary["max_open_delta_mb"] = float(max_open)
    summary["max_close_delta_mb"] = float(max_close)
    summary["cpu_verdict_mismatches"] = mismatches
    return {
        "decision": "KeepCurrent" if reasons else "EligibleForProposal",
        "summary": summary,
        "reasons": reasons,
    }


def print_verdict(payload, as_json):
    summary = payload["summary"]
    if as_json:
        print(json.dumps(payload, indent=2, sort_keys=True))
        return
    print(
        f"PAIRED_JUDGE decision={payload['decision']} "
        f"total_pairs={summary['total_pairs']} visible_pairs={summary['visible_pairs']} "
        f"hidden_pairs={summary['hidden_pairs']} "
        f"max_open_delta_mb={summary['max_open_delta_mb']} "
        f"max_close_delta_mb={summary['max_close_delta_mb']} "
        f"cpu_verdict_mismatches={summary['cpu_verdict_mismatches']} "
        "requires_user_yes_and_adr_0006=true"
    )
    for reason in payload["reasons"]:
        print(f"PAIRED_REASON {reason}")


def tokens_of(line):
    values = {}
    for token in line.split():
        key, separator, value = token.partition("=")
        if separator and key not in values:
            values[key] = value
    return values


def decimal_token(field, token, line_number):
    try:
        return Decimal(token)
    except InvalidOperation:
        raise Refusal(
            f"line {line_number}: {field}={token!r} is not a number"
        ) from None


def parse_settings_log(text):
    """Extract the paired readings from a paired Settings gate log.

    Real field names only (see the module docstring for provenance). Every
    reading is taken from its explicit duration line; a reading that is not
    there is missing data and refuses the record -- nothing is defaulted from
    today's single-duration lines."""
    idle = {}
    open_readings = {}
    close_readings = {}
    range_rows = {"settings_open_mb": [], "settings_closed_mb": []}
    done = False
    for number, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if stripped == "GATE done":
            done = True
            continue
        if stripped.startswith("GATE idle pane="):
            fields = tokens_of(stripped)
            seconds = fields.get("seconds")
            if seconds not in ("10", "30"):
                continue
            for required in ("pane", "cpu_pct"):
                if required not in fields:
                    raise Refusal(f"line {number}: GATE idle is missing {required}=")
            try:
                pane = int(fields["pane"])
            except ValueError:
                raise Refusal(
                    f"line {number}: pane={fields['pane']!r} is not an integer"
                ) from None
            if pane not in (0, 1, 2):
                raise Refusal(f"line {number}: pane={pane} is not one of 0, 1, 2")
            key = (pane, int(seconds))
            if key in idle:
                raise Refusal(
                    f"line {number}: duplicate idle reading for pane={pane} "
                    f"seconds={seconds}"
                )
            idle[key] = decimal_token("cpu_pct", fields["cpu_pct"], number)
        elif stripped.startswith("GATE memory_open_mb="):
            fields = tokens_of(stripped)
            seconds = fields.get("seconds")
            if seconds not in ("6", "14"):
                continue
            if int(seconds) in open_readings:
                raise Refusal(
                    f"line {number}: duplicate memory_open_mb reading for seconds={seconds}"
                )
            open_readings[int(seconds)] = decimal_token(
                "memory_open_mb", fields["memory_open_mb"], number
            )
        elif stripped.startswith("GATE memory_close "):
            fields = tokens_of(stripped)
            seconds = fields.get("seconds")
            if seconds not in ("6", "14"):
                continue
            if "after_mb" not in fields:
                raise Refusal(f"line {number}: GATE memory_close is missing after_mb=")
            if int(seconds) in close_readings:
                raise Refusal(
                    f"line {number}: duplicate memory_close reading for seconds={seconds}"
                )
            close_readings[int(seconds)] = decimal_token(
                "after_mb", fields["after_mb"], number
            )
        elif stripped.startswith("GATE_RANGE "):
            fields = tokens_of(stripped)
            name = fields.get("name")
            if name in range_rows:
                if "measured_mb" not in fields:
                    raise Refusal(
                        f"line {number}: GATE_RANGE name={name} is missing measured_mb="
                    )
                range_rows[name].append(
                    decimal_token("measured_mb", fields["measured_mb"], number)
                )

    missing = []
    if 6 not in open_readings:
        missing.append("open_6s_mb")
    if 14 not in open_readings:
        missing.append("open_14s_mb")
    if 6 not in close_readings:
        missing.append("close_6s_mb")
    if 14 not in close_readings:
        missing.append("close_14s_mb")
    for pane in (0, 1, 2):
        for seconds in (10, 30):
            if (pane, seconds) not in idle:
                missing.append(f"idle pane={pane} seconds={seconds}")
    for name in ("settings_open_mb", "settings_closed_mb"):
        if not range_rows[name]:
            missing.append(f"GATE_RANGE {name}")
    if not done:
        missing.append("GATE done")
    if missing:
        raise Refusal(
            "settings log is missing paired readings: " + ", ".join(missing)
        )

    for name, expected in (
        ("settings_open_mb", open_readings[14]),
        ("settings_closed_mb", close_readings[14]),
    ):
        distinct = set(range_rows[name])
        if len(distinct) > 1:
            raise Refusal(
                f"GATE_RANGE {name} has conflicting measured_mb values "
                f"{sorted(plain_decimal(v) for v in distinct)}"
            )
        measured = range_rows[name][0]
        if measured != expected:
            raise Refusal(
                f"GATE_RANGE {name} measured_mb={plain_decimal(measured)} does not match "
                f"the seconds=14 reading {plain_decimal(expected)}"
            )

    return {
        "open_6s": open_readings[6],
        "open_14s": open_readings[14],
        "close_6s": close_readings[6],
        "close_14s": close_readings[14],
        "idle": idle,
    }


def git_head_commit():
    result = subprocess.run(
        ["git", "-C", str(ROOT), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    commit = result.stdout.strip()
    if result.returncode != 0 or not commit:
        raise Refusal(
            "commit: cannot determine the measured commit from git "
            f"({result.stderr.strip()}); pass --commit"
        )
    return commit


def refuse(message):
    print(f"PAIRED_REFUSED: {message}", file=sys.stderr)
    return 1


def command_record(args):
    try:
        log_text = Path(args.settings_log).read_text(encoding="utf-8", errors="ignore")
    except OSError as error:
        return refuse(f"cannot read settings log {args.settings_log}: {error}")
    try:
        readings = parse_settings_log(log_text)
        commit = args.commit or git_head_commit()
        timestamp = args.timestamp_utc or datetime.now(timezone.utc).strftime(
            "%Y-%m-%dT%H:%M:%SZ"
        )
        record = {
            "run_id": args.run_id,
            "tier": args.tier,
            "commit": commit,
            "timestamp_utc": timestamp,
            "memory_pair": {
                "open_6s_mb": float(readings["open_6s"]),
                "open_14s_mb": float(readings["open_14s"]),
                "close_6s_mb": float(readings["close_6s"]),
                "close_14s_mb": float(readings["close_14s"]),
            },
            "idle_cpu_pairs": [
                {
                    "pane_id": pane,
                    "cpu_10s_pct": float(readings["idle"][(pane, 10)]),
                    "cpu_30s_pct": float(readings["idle"][(pane, 30)]),
                    "ceiling_pct": IDLE_CPU_CEILING_PCT,
                }
                for pane in (0, 1, 2)
            ],
        }
        validate_record(record)
    except Refusal as error:
        return refuse(str(error))

    out = Path(args.out)
    if out.is_file():
        try:
            existing = parse_jsonl(out.read_text(encoding="utf-8"))
        except (OSError, Refusal) as error:
            return refuse(f"existing paired file {out} cannot be trusted: {error}")
        if any(entry["run_id"] == record["run_id"] for entry in existing):
            return refuse(
                f"duplicate_run_id: run_id={record['run_id']} is already in {out}"
            )
    try:
        out.parent.mkdir(parents=True, exist_ok=True)
        with out.open("a", encoding="utf-8") as handle:
            handle.write(json.dumps(record, allow_nan=False) + "\n")
    except OSError as error:
        return refuse(f"cannot append to {out}: {error}")
    print(
        f"PAIRED_RECORDED run_id={record['run_id']} tier={record['tier']} out={out}"
    )
    return 0


def command_judge(args):
    try:
        text = Path(args.input).read_text(encoding="utf-8")
    except OSError as error:
        payload = {
            "decision": "KeepCurrent",
            "summary": empty_summary(),
            "reasons": [f"cannot read input {args.input}: {error}"],
        }
        print_verdict(payload, args.json)
        return 1
    try:
        records = parse_jsonl(text)
    except Refusal as error:
        payload = {
            "decision": "KeepCurrent",
            "summary": empty_summary(),
            "reasons": [str(error)],
        }
        print_verdict(payload, args.json)
        return 1
    payload = evaluate(records)
    print_verdict(payload, args.json)
    return 0 if payload["decision"] == "EligibleForProposal" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    subparsers = parser.add_subparsers(dest="command", required=True)

    record = subparsers.add_parser("record", help="record one paired run from a Settings log")
    record.add_argument("--out", required=True)
    record.add_argument("--run-id", required=True)
    record.add_argument("--tier", required=True, help="hidden or visible")
    record.add_argument("--settings-log", required=True)
    record.add_argument("--commit", default=None, help="measured commit (default: git HEAD)")
    record.add_argument(
        "--timestamp-utc", default=None, help="record time (default: now, UTC)"
    )
    record.set_defaults(handler=command_record)

    judge = subparsers.add_parser("judge", help="judge a paired-study JSONL file")
    judge.add_argument("--input", required=True)
    judge.add_argument("--json", action="store_true")
    judge.set_defaults(handler=command_judge)

    args = parser.parse_args()
    return args.handler(args)


if __name__ == "__main__":
    sys.exit(main())
