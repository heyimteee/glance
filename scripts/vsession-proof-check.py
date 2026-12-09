#!/usr/bin/env python3
"""Strictly check the `GLANCE_PROOF` line printed by `glance-gate proved`.

The visible-only final must not accept "some program exited 0 and printed something". The line
must be exactly one `GLANCE_PROOF {json}`, schema 1, one run id, one serial lane and one session
slot, the app and runner hashes the final measured, and exactly the hidden stages in
`scripts/glance-proof-stages.txt` (including soak.chained-10).

Every field the proof line claims is re-derived from the proving journal rather than trusted:
the journal must be valid `JournalEvent` JSONL, its one `run_started` must name this run, the
hidden mode and 1/1 lanes/slots and the committed stage set, its one `run_finished` must be a
pass, and every committed stage must have exactly one fresh passing `stage_finished` whose key
matches the proof. Later `*.jsonl` journals cannot hide a failure with the same key. When a store
is present (`--store-dir`, `$GLANCE_GATE_STORE`, or `<journal-dir>/verdicts`), each keyed proof
stage is also bound to its stored pass (stage, run, time and inputs).

Run: scripts/vsession-proof-check.py --proof FILE --stages FILE \
        --app-sha SHA256 --runner-sha SHA256 --journal-dir DIR [--store-dir DIR]
"""
import argparse
import hashlib
import json
import os
import re
import sys
from pathlib import Path

HEX64 = re.compile(r"^[0-9a-f]{64}$")
MAX_PROOF_BYTES = 1 << 20
JOURNAL_SCHEMA = 5
STORE_SCHEMA = 1
JOURNAL_KINDS = {
    "run_started",
    "preflight_finished",
    "stage_started",
    "stage_attempt",
    "stage_finished",
    "stored_ignored",
    "run_finished",
    "run_note",
}

# `run::USER_INPUT_INVALID`, the only reason `proved.rs` accepts on an earlier attempt.
USER_INPUT_INVALID = "real user input moved the cursor or changed the front app"
SAFETY_CHECKS = {"real_cursor_unchanged", "front_app_unchanged"}
# `proved.rs` compares `stage_finished.repeats` to the plan's `stage.repeats.max(1)`.
# The hidden catalog has one repeated stage: the soak's ten chained runs. Every other
# hidden stage runs once.
EXPECTED_REPEATS = {"soak.chained-10": 10}


def fail(message: str) -> int:
    print(f"PROOF FAIL: {message}", file=sys.stderr)
    return 1


def reject_constant(value):
    raise ValueError(f"invalid JSON constant {value}")


def loads_json(text):
    return json.loads(text, parse_constant=reject_constant)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def stage_ids(path: Path):
    ids = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        ids.append(line)
    return ids


def parse_line(path: Path):
    if not path.is_file():
        raise ValueError(f"missing proof file: {path}")
    if path.stat().st_size > MAX_PROOF_BYTES:
        raise ValueError("proof file is larger than 1 MiB")
    text = path.read_text(encoding="utf-8", errors="strict")
    lines = text.splitlines()
    if len(lines) != 1:
        raise ValueError(
            f"expected exactly one GLANCE_PROOF line, found {len(lines)} line(s)"
        )
    line = lines[0].rstrip("\r")
    if not line.startswith("GLANCE_PROOF "):
        raise ValueError("the only line is not GLANCE_PROOF")
    try:
        payload = loads_json(line[len("GLANCE_PROOF "):])
    except ValueError as error:
        raise ValueError(f"GLANCE_PROOF is not valid JSON ({error})")
    if not isinstance(payload, dict):
        raise ValueError("GLANCE_PROOF is not a JSON object")
    return payload


def require_hex(payload, key):
    value = payload.get(key)
    if not isinstance(value, str) or not HEX64.match(value):
        raise ValueError(f"{key} is not a 64-character lowercase SHA-256")
    return value


def is_int(value):
    return isinstance(value, int) and not isinstance(value, bool)


def require_int(payload, key, expected=None):
    value = payload.get(key)
    if not is_int(value):
        raise ValueError(f"{key} is not an integer")
    if expected is not None and value != expected:
        raise ValueError(f"{key} is {value}, expected {expected}")
    return value


def shape_error(path: Path, index: int, message: str):
    raise ValueError(f"{path}:{index}: {message}")


def require_bool(event, field, path, index):
    if not isinstance(event.get(field), bool):
        shape_error(path, index, f"{event['kind']} {field} is not a boolean")


def require_int_field(event, field, path, index, *, optional=False, minimum=None):
    if field not in event:
        if optional:
            return
        shape_error(path, index, f"{event['kind']} has no {field}")
    value = event[field]
    if not is_int(value):
        shape_error(path, index, f"{event['kind']} {field} is not an integer")
    if minimum is not None and value < minimum:
        shape_error(path, index, f"{event['kind']} {field} is below {minimum}")


def require_str(event, field, path, index, *, optional=False):
    if field not in event:
        if optional:
            return
        shape_error(path, index, f"{event['kind']} has no {field}")
    value = event[field]
    if value is None and optional:
        return
    if not isinstance(value, str):
        shape_error(path, index, f"{event['kind']} {field} is not a string")


def require_obj(event, field, path, index, *, optional=False):
    if field not in event:
        if optional:
            return
        shape_error(path, index, f"{event['kind']} has no {field}")
    value = event[field]
    if value is None and optional:
        return
    if not isinstance(value, dict):
        shape_error(path, index, f"{event['kind']} {field} is not an object")


def require_list(event, field, path, index, *, optional=False):
    if field not in event:
        if optional:
            return
        shape_error(path, index, f"{event['kind']} has no {field}")
    if not isinstance(event[field], list):
        shape_error(path, index, f"{event['kind']} {field} is not a list")


def require_str_list(event, field, path, index, *, optional=False):
    if field not in event:
        if optional:
            return
        shape_error(path, index, f"{event['kind']} has no {field}")
    value = event[field]
    if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
        shape_error(path, index, f"{event['kind']} {field} is not a list of strings")


def validate_verdict(value, path, index):
    if not isinstance(value, dict):
        shape_error(path, index, "verdict is not an object")
    kind = value.get("verdict")
    if kind == "pass":
        return
    if kind == "fail":
        if value.get("class") not in {"product", "harness", "environment"}:
            shape_error(path, index, "fail verdict has no valid class")
        if not isinstance(value.get("reason"), str):
            shape_error(path, index, "fail verdict has no reason")
        return
    if kind == "environment":
        if not isinstance(value.get("reason"), str):
            shape_error(path, index, "environment verdict has no reason")
        return
    shape_error(path, index, f"unknown verdict {kind!r}")


def validate_outcome(value, path, index, *, allow_invalid=False):
    if not isinstance(value, dict):
        shape_error(path, index, "outcome is not an object")
    kind = value.get("outcome")
    if kind == "pass":
        return
    if kind in {"warn", "fail"}:
        validate_verdict(value.get("verdict"), path, index)
        return
    if kind in {"skipped", "not_finished"}:
        if not isinstance(value.get("reason"), str):
            shape_error(path, index, f"{kind} outcome has no reason")
        return
    if kind == "invalid":
        if not allow_invalid:
            shape_error(path, index, "an invalid outcome is only valid on a stage_attempt")
        # `StageOutcome::Invalid` has exactly `outcome` and `reason`; the reason is the
        # runner's one constant. `proved.rs` compares the same string exactly.
        if set(value) != {"outcome", "reason"}:
            shape_error(path, index, "an invalid outcome has unexpected fields")
        if value.get("reason") != USER_INPUT_INVALID:
            shape_error(path, index, "an invalid outcome reason is not real user input")
        return
    shape_error(path, index, f"unknown outcome {kind!r}")


def validate_inputs(value, path, index):
    if not isinstance(value, list):
        shape_error(path, index, "inputs is not a list")
    for item in value:
        if not isinstance(item, dict):
            shape_error(path, index, "an input is not an object")
        if not isinstance(item.get("key"), str) or not isinstance(
            item.get("value"), str
        ):
            shape_error(path, index, "an input has no key/value strings")


def validate_evidence(value, path, index):
    if not isinstance(value, list):
        shape_error(path, index, "evidence is not a list")
    for item in value:
        if not isinstance(item, dict):
            shape_error(path, index, "an evidence entry is not an object")
        if not isinstance(item.get("path"), str) or not isinstance(
            item.get("digest"), str
        ):
            shape_error(path, index, "an evidence entry has no path/digest strings")


def validate_checks(value, path, index):
    if not isinstance(value, list):
        shape_error(path, index, "checks is not a list")
    for item in value:
        if not isinstance(item, dict):
            shape_error(path, index, "a check is not an object")
        if not isinstance(item.get("id"), str) or not isinstance(
            item.get("ok"), bool
        ):
            shape_error(path, index, "a check has no id/ok")


def validate_host(value, path, index):
    if not isinstance(value, dict):
        shape_error(path, index, "run_started host is not an object")
    if not isinstance(value.get("os"), str):
        shape_error(path, index, "run_started host has no os")
    if not is_int(value.get("harness_protocol")):
        shape_error(path, index, "run_started host has no harness_protocol")
    if not isinstance(value.get("ceilings_digest"), str):
        shape_error(path, index, "run_started host has no ceilings_digest")
    for field in ("macos_build", "display", "hardware"):
        if field in value and value[field] is not None and not isinstance(
            value[field], str
        ):
            shape_error(path, index, f"run_started host {field} is not a string")


def validate_process(value, path, index):
    if not isinstance(value, dict):
        shape_error(path, index, "stage_started process is not an object")
    if not is_int(value.get("token")) or not is_int(value.get("pid")):
        shape_error(path, index, "stage_started process has no token/pid")
    if value.get("pgid") is not None and not is_int(value["pgid"]):
        shape_error(path, index, "stage_started process pgid is not an integer")


def validate_exit(value, path, index):
    if value is None:
        return
    if not isinstance(value, dict):
        shape_error(path, index, "exit is not an object")
    for field in ("code", "signal"):
        if field not in value:
            shape_error(path, index, f"exit has no {field}")
        if value[field] is not None and not is_int(value[field]):
            shape_error(path, index, f"exit {field} is not an integer")


def validate_stored(value, path, index):
    if value is None:
        return
    if not isinstance(value, dict):
        shape_error(path, index, "stored is not an object")
    if not isinstance(value.get("run_id"), str):
        shape_error(path, index, "stored has no run_id")
    if not is_int(value.get("recorded_unix_ms")):
        shape_error(path, index, "stored has no recorded_unix_ms")


def validate_event_shape(event, path: Path, index: int):
    kind = event["kind"]
    require_int_field(event, "time_ms", path, index, minimum=0)
    if kind == "run_started":
        require_str(event, "mode", path, index)
        require_obj(event, "host", path, index)
        validate_host(event["host"], path, index)
        require_str_list(event, "stage_ids", path, index)
        require_str_list(event, "preflight_ids", path, index)
        require_list(event, "deferred", path, index)
        if event.get("approval") is not None:
            require_obj(event, "approval", path, index, optional=True)
        if event.get("out_dir") is not None:
            require_str(event, "out_dir", path, index, optional=True)
        require_int_field(event, "lanes", path, index, optional=True)
        require_int_field(event, "session_slots", path, index, optional=True)
    elif kind == "preflight_finished":
        require_str(event, "id", path, index)
        require_str(event, "description", path, index)
        require_obj(event, "result", path, index)
        result = event["result"]
        if not isinstance(result.get("ok"), bool):
            shape_error(path, index, "preflight result has no ok")
        if not isinstance(result.get("detail"), str):
            shape_error(path, index, "preflight result has no detail")
        if not isinstance(result.get("skipped"), bool):
            shape_error(path, index, "preflight result has no skipped")
        require_obj(event, "verdict", path, index)
        validate_verdict(event["verdict"], path, index)
    elif kind == "stage_started":
        require_str(event, "stage_id", path, index)
        require_int_field(event, "sequence", path, index)
        require_str(event, "tier", path, index)
        require_str(event, "priority", path, index)
        if event.get("process") is not None:
            validate_process(event["process"], path, index)
    elif kind == "stage_attempt":
        require_str(event, "stage_id", path, index)
        require_int_field(event, "sequence", path, index, minimum=1)
        require_int_field(event, "attempt", path, index, minimum=1)
        require_obj(event, "outcome", path, index)
        outcome = event["outcome"]
        if not isinstance(outcome, dict) or outcome.get("outcome") != "invalid":
            shape_error(path, index, "a stage_attempt outcome is not invalid")
        validate_outcome(outcome, path, index, allow_invalid=True)
        require_list(event, "checks", path, index)
        validate_checks(event["checks"], path, index)
        require_int_field(event, "duration_ms", path, index, minimum=0)
    elif kind == "stage_finished":
        require_str(event, "stage_id", path, index)
        require_int_field(event, "sequence", path, index)
        require_str(event, "tier", path, index)
        require_int_field(event, "repeats", path, index)
        require_list(event, "inputs", path, index)
        validate_inputs(event["inputs"], path, index)
        if event.get("key") is not None:
            require_str(event, "key", path, index, optional=True)
        validate_stored(event.get("stored"), path, index)
        if "recorded" in event:
            require_bool(event, "recorded", path, index)
        if "keepable" in event:
            require_bool(event, "keepable", path, index)
        if event.get("unstorable") is not None:
            require_str(event, "unstorable", path, index, optional=True)
        require_list(event, "evidence", path, index, optional=True)
        if "evidence" in event:
            validate_evidence(event["evidence"], path, index)
        require_obj(event, "outcome", path, index)
        validate_outcome(event["outcome"], path, index)
        require_int_field(event, "duration_ms", path, index, minimum=0)
        validate_exit(event.get("exit"), path, index)
        require_list(event, "checks", path, index)
        validate_checks(event["checks"], path, index)
        require_bool(event, "real_input", path, index)
        if event.get("cleanup") is not None:
            require_str(event, "cleanup", path, index, optional=True)
        if event.get("note") is not None:
            require_str(event, "note", path, index, optional=True)
    elif kind == "stored_ignored":
        require_str(event, "path", path, index)
        require_str(event, "reason", path, index)
    elif kind == "run_finished":
        require_obj(event, "verdict", path, index)
        validate_verdict(event["verdict"], path, index)
        require_int_field(event, "exit_code", path, index)
        require_int_field(event, "duration_ms", path, index, minimum=0)
        if "dropped_env" in event:
            require_str_list(event, "dropped_env", path, index)
        if event.get("bundle_digest") is not None:
            require_str(event, "bundle_digest", path, index, optional=True)
    elif kind == "run_note":
        require_str(event, "note", path, index)


def parse_journal(text: str, path: Path):
    events = []
    for index, line in enumerate(text.split("\n"), 1):
        if line.endswith("\r"):
            line = line[:-1]
        if not line.strip():
            continue
        try:
            event = loads_json(line)
        except ValueError as error:
            raise ValueError(f"{path}:{index}: not valid JSONL ({error})")
        if not isinstance(event, dict):
            raise ValueError(f"{path}:{index}: journal line is not a JSON object")
        kind = event.get("kind")
        if kind not in JOURNAL_KINDS:
            raise ValueError(f"{path}:{index}: unknown journal kind {kind!r}")
        schema = event.get("schema")
        if not is_int(schema) or schema != JOURNAL_SCHEMA:
            raise ValueError(
                f"{path}:{index}: journal schema {schema!r} is not {JOURNAL_SCHEMA}"
            )
        run_id = event.get("run_id")
        if not isinstance(run_id, str) or not run_id:
            raise ValueError(f"{path}:{index}: journal event has no run_id")
        validate_event_shape(event, path, index)
        events.append(event)
    return events


def accepted_outcome(event, stage_id):
    outcome = event.get("outcome")
    if not isinstance(outcome, dict):
        return False
    kind = outcome.get("outcome")
    if kind == "pass":
        return True
    # `proved.rs` accepts only a load-flagged warning from a stage that allows an
    # inconclusive exit. In the hidden gate only `settings.hidden` allows exit 75.
    if kind == "warn" and stage_id == "settings.hidden":
        exit_status = event.get("exit")
        return isinstance(exit_status, dict) and exit_status.get("code") == 75
    return False


def expects_failures(stage_id):
    # The hidden catalog's canaries and negative controls are named `.canary`,
    # `-canary.N` or `.negative.N`; they are the only passing stages that may report
    # failed checks (their declared `must_fail` targets).
    return (
        ".canary" in stage_id
        or "-canary." in stage_id
        or ".negative." in stage_id
    )


def user_input_safety_only(checks, expected_failed):
    """Mirror `run::unexpected_user_safety_only`.

    `expected_failed` is the failed-check set the final passing attempt also reports (a
    canary's expected failures). Every one of them must still be present and failing in the
    invalid attempt: an attempt that dropped or passed a canary target did not fail it, so a
    user move must not excuse that attempt and buy a retry.

    Every other failed check must be one of the two safety checks, attributed to the user by
    the live listen-only detector. A dylib/HIDIdleTime attribution is not positive proof, and
    an unexpected product failure is never excused.
    """
    failed_ids = {check["id"] for check in checks if not check["ok"]}
    if not set(expected_failed) <= failed_ids:
        return False
    unexpected = [
        check for check in checks if not check["ok"] and check["id"] not in expected_failed
    ]
    if not unexpected:
        return False
    for check in unexpected:
        if check["id"] not in SAFETY_CHECKS:
            return False
        detail = check.get("detail")
        if not isinstance(detail, dict):
            return False
        if detail.get("attribution") != "user":
            return False
        if detail.get("user_input_source") != "detector":
            return False
    return True


def verify_soak_check(event, stage_id):
    """The soak's internal replaced runs are not `stage_attempt` records.

    `run.rs` reads `SOAK ... invalid_user_runs=N` and writes `soak.invalid-user-runs`;
    a passing soak must show that check, at most two replaced runs and no failed
    `soak.user-input-alive` check.
    """
    checks = {check["id"]: check for check in event["checks"]}
    summary = checks.get("soak.invalid-user-runs")
    if summary is None:
        raise ValueError(
            f"journal soak stage {stage_id} has no soak.invalid-user-runs check"
        )
    if summary.get("ok") is not True:
        raise ValueError(
            f"journal soak stage {stage_id} reports a failed soak.invalid-user-runs "
            "check (invalid_user_runs)"
        )
    detail = summary.get("detail")
    count = detail.get("invalid_user_runs") if isinstance(detail, dict) else None
    if not is_int(count) or count < 0:
        raise ValueError(
            f"journal soak stage {stage_id} has no non-negative integer invalid_user_runs"
        )
    if count > 2:
        raise ValueError(
            f"journal soak stage {stage_id} replaced {count} runs; the runner allows two"
        )
    alive = checks.get("soak.user-input-alive")
    if alive is not None and alive.get("ok") is not True:
        raise ValueError(
            f"journal soak stage {stage_id} replaced a run but the user-input detector "
            "is not running"
        )


def verify_proving_journal(events, run_id, allowed, proof_keys):
    allowed_set = set(allowed)
    for event in events:
        if event["run_id"] != run_id:
            raise ValueError(
                f"journal event {event['kind']} names run {event['run_id']!r}, "
                f"expected {run_id!r}"
            )

    check_ids = set()
    for event in events:
        if event["kind"] == "stage_started" and event.get("process") is None:
            stage_id = event.get("stage_id")
            if isinstance(stage_id, str) and stage_id:
                check_ids.add(stage_id)

    started = [event for event in events if event["kind"] == "run_started"]
    if len(started) != 1:
        raise ValueError(
            f"journal has {len(started)} run_started events; exactly one is required"
        )
    started = started[0]
    if started.get("mode") != "hidden":
        raise ValueError(
            f"journal run_started mode is {started.get('mode')!r}, expected 'hidden'"
        )
    lanes = started.get("lanes")
    if not is_int(lanes) or lanes != 1:
        raise ValueError(f"journal run_started lanes is {lanes!r}, expected 1")
    session_slots = started.get("session_slots")
    if not is_int(session_slots) or session_slots != 1:
        raise ValueError(
            f"journal run_started session slots is {session_slots!r}, expected 1"
        )
    started_ids = started.get("stage_ids")
    if not isinstance(started_ids, list) or not all(
        isinstance(stage_id, str) and stage_id for stage_id in started_ids
    ):
        raise ValueError("journal run_started stage_ids is not a list of stage ids")
    if len(started_ids) != len(allowed) or set(started_ids) != allowed_set:
        raise ValueError(
            "journal run_started stage_ids do not match the committed hidden stages "
            f"(journal {len(started_ids)}, committed {len(allowed)})"
        )

    finished = [event for event in events if event["kind"] == "run_finished"]
    if len(finished) != 1:
        raise ValueError(
            f"journal has {len(finished)} run_finished events; exactly one is required"
        )
    finished = finished[0]
    verdict = finished.get("verdict")
    if not isinstance(verdict, dict) or verdict.get("verdict") != "pass":
        raise ValueError(f"journal run_finished verdict is not a pass: {verdict!r}")
    exit_code = finished.get("exit_code")
    if not is_int(exit_code) or exit_code != 0:
        raise ValueError(
            f"journal run_finished exit_code is {exit_code!r}, expected 0"
        )

    stage_events = {}
    positions = {}
    for position, event in enumerate(events):
        if event["kind"] != "stage_finished":
            continue
        stage_id = event.get("stage_id")
        if not isinstance(stage_id, str) or not stage_id:
            raise ValueError("a journal stage_finished has no stage_id")
        if stage_id not in allowed_set:
            raise ValueError(f"journal stage_finished names unlisted stage {stage_id}")
        if stage_id in stage_events:
            raise ValueError(f"journal stage {stage_id} finished more than once")
        if event.get("tier") != "hidden":
            raise ValueError(
                f"journal stage {stage_id} tier is {event.get('tier')!r}, expected 'hidden'"
            )
        repeats = event.get("repeats")
        expected_repeats = EXPECTED_REPEATS.get(stage_id, 1)
        if not is_int(repeats) or repeats != expected_repeats:
            raise ValueError(
                f"journal stage {stage_id} repeats is {repeats!r}, expected "
                f"{expected_repeats}"
            )
        if event.get("stored") is not None:
            raise ValueError(
                f"journal stage {stage_id} was stored ({event.get('stored')!r}); "
                "a proof must be a fresh run"
            )
        key = event.get("key")
        if key is not None:
            if not isinstance(key, str) or not key:
                raise ValueError(f"journal stage {stage_id} has a non-string key")
            expected = proof_keys[stage_id]
            if key != expected:
                raise ValueError(
                    f"journal stage {stage_id} key {key} does not match the proof key "
                    f"{expected}"
                )
        else:
            # A check stage never computes a key in `run.rs`, so it legitimately has
            # neither a key nor an unstorable reason. A command stage without a key
            # must say why it has none.
            if stage_id not in check_ids:
                unstorable = event.get("unstorable")
                if not isinstance(unstorable, str) or not unstorable.strip():
                    raise ValueError(
                        f"journal stage {stage_id} has neither a key nor an "
                        "unstorable reason"
                    )
        if not accepted_outcome(event, stage_id):
            raise ValueError(
                f"journal stage {stage_id} outcome is not a pass: {event.get('outcome')!r}"
            )
        if stage_id.startswith("soak."):
            verify_soak_check(event, stage_id)
        failed = [check for check in event["checks"] if not check["ok"]]
        if failed and not expects_failures(stage_id):
            raise ValueError(
                f"journal stage {stage_id} is not a canary but reports failed checks: "
                f"{[check['id'] for check in failed]}"
            )
        stage_events[stage_id] = event
        positions[stage_id] = position

    missing = sorted(allowed_set - set(stage_events))
    if missing:
        raise ValueError(f"journal has no stage_finished for: {missing}")

    attempts_by_stage = {}
    for position, event in enumerate(events):
        if event["kind"] != "stage_attempt":
            continue
        stage_id = event["stage_id"]
        if stage_id not in allowed_set:
            raise ValueError(f"journal stage_attempt names unlisted stage {stage_id}")
        attempts_by_stage.setdefault(stage_id, []).append((position, event))
    for stage_id, records in attempts_by_stage.items():
        if stage_id not in stage_events:
            raise ValueError(
                f"journal has a stage_attempt for {stage_id} but no stage_finished"
            )
        finish = stage_events[stage_id]
        if len(records) > 2:
            raise ValueError(
                f"journal stage {stage_id} has {len(records)} invalid attempts; the "
                "runner allows two repeats (three attempts total) and then the stage "
                "is environment, never a pass"
            )
        numbers = [event["attempt"] for _position, event in records]
        if numbers != list(range(1, len(records) + 1)):
            raise ValueError(
                f"journal stage {stage_id} attempt numbers {numbers} are not "
                f"1..{len(records)}"
            )
        expected_failed = {
            check["id"] for check in finish["checks"] if not check["ok"]
        }
        for position, event in records:
            if position > positions[stage_id]:
                raise ValueError(
                    f"journal stage {stage_id} attempt {event['attempt']} appears "
                    "after its stage_finished; an attempt must appear before the finish"
                )
            if event["sequence"] != finish["sequence"]:
                raise ValueError(
                    f"journal stage {stage_id} attempt {event['attempt']} sequence "
                    f"{event['sequence']} does not match the stage_finished sequence "
                    f"{finish['sequence']}"
                )
            if not user_input_safety_only(event["checks"], expected_failed):
                raise ValueError(
                    f"journal stage {stage_id} attempt {event['attempt']} is invalid "
                    "for a reason other than real user input"
                )
    return stage_events


def verify_later_journals(journal_dir, proving, allowed, proof_keys):
    allowed_set = set(allowed)
    for path in sorted(journal_dir.glob("*.jsonl")):
        if path == proving:
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="strict")
            events = parse_journal(text, path)
        except (OSError, ValueError) as error:
            raise ValueError(
                f"a later journal {path} cannot be read, so it cannot be ruled out: "
                f"{error}"
            )
        started = [event for event in events if event["kind"] == "run_started"]
        if started and path.stem != started[-1]["run_id"]:
            raise ValueError(
                f"a later journal {path} cannot be read, so it cannot be ruled out: "
                f"the RunStarted run id {started[-1]['run_id']} does not match the "
                "file name"
            )
        seen = set()
        for event in events:
            if event["kind"] != "stage_finished":
                continue
            stage_id = event.get("stage_id")
            if not isinstance(stage_id, str) or not stage_id:
                raise ValueError(
                    f"a later journal {path} cannot be read, so it cannot be ruled "
                    "out: a stage_finished has no stage_id"
                )
            if stage_id in seen:
                raise ValueError(
                    f"a later journal {path} cannot be read, so it cannot be ruled "
                    f"out: stage {stage_id} finished more than once"
                )
            seen.add(stage_id)
            if stage_id not in allowed_set:
                continue
            key = event.get("key")
            if key is None or key != proof_keys[stage_id]:
                continue
            if not accepted_outcome(event, stage_id):
                raise ValueError(
                    f"{stage_id}: a later run {path.name} failed this stage with the "
                    "same inputs"
                )


def verify_store(store_dir, proof_stages, stage_events, run_id):
    for entry in proof_stages:
        stage_id = entry["id"]
        key = entry["key"]
        unix_ms = entry["unix_ms"]
        event = stage_events[stage_id]
        if event.get("key") is None:
            # A journal-only stage has no stored pass; `proved.rs` never consults the
            # store for it, so there is no entry to bind.
            continue
        path = store_dir / f"{key}.json"
        if not path.is_file():
            raise ValueError(f"stage {stage_id} has no store entry at {path}")
        try:
            stored = loads_json(path.read_text(encoding="utf-8", errors="strict"))
        except (OSError, ValueError) as error:
            raise ValueError(f"store entry {path} is unreadable: {error}")
        if not isinstance(stored, dict):
            raise ValueError(f"store entry {path} is not a JSON object")
        schema = stored.get("schema")
        if not is_int(schema) or schema != STORE_SCHEMA:
            raise ValueError(
                f"store entry {path} schema is {schema!r}, expected {STORE_SCHEMA}"
            )
        for field, expected in (
            ("key", key),
            ("stage_id", stage_id),
            ("run_id", run_id),
        ):
            if stored.get(field) != expected:
                raise ValueError(
                    f"store entry {path} {field} is {stored.get(field)!r}, "
                    f"expected {expected!r}"
                )
        recorded = stored.get("recorded_unix_ms")
        if not is_int(recorded) or recorded != unix_ms:
            raise ValueError(
                f"store entry {path} recorded_unix_ms is {recorded!r}, "
                f"expected {unix_ms}"
            )
        if stored.get("inputs") != event.get("inputs"):
            raise ValueError(
                f"store entry {path} inputs do not match the proving journal"
            )
        if stored.get("evidence", []) != event.get("evidence", []):
            raise ValueError(
                f"store entry {path} evidence does not match the proving journal"
            )


def check(payload, allowed_ids, app_sha, runner_sha, journal_dir, store_dir=None):
    require_int(payload, "schema", 1)
    run_id = payload.get("run_id")
    if not isinstance(run_id, str) or not run_id or re.search(r"\s", run_id):
        raise ValueError("run_id is missing or contains whitespace")
    journal_sha = require_hex(payload, "journal_sha256")
    if require_hex(payload, "app_sha256") != app_sha:
        raise ValueError("app_sha256 does not name the proved app")
    if require_hex(payload, "runner_sha256") != runner_sha:
        raise ValueError("runner_sha256 does not name $GLANCE_GATE_BIN")
    require_int(payload, "lanes", 1)
    require_int(payload, "slots", 1)

    stages = payload.get("stages")
    if not isinstance(stages, list) or not stages:
        raise ValueError("stages must be a non-empty list")
    count = require_int(payload, "count")
    if count != len(stages):
        raise ValueError(f"count is {count}, but stages has {len(stages)} entry(ies)")

    allowed = set(allowed_ids)
    if len(allowed) != len(allowed_ids):
        raise ValueError("the committed hidden stage list contains duplicates")
    seen = set()
    proof_keys = {}
    for entry in stages:
        if not isinstance(entry, dict):
            raise ValueError("every stage entry must be an object")
        stage_id = entry.get("id")
        if not isinstance(stage_id, str) or not stage_id:
            raise ValueError("a stage entry has no id")
        if stage_id in seen:
            raise ValueError(f"stage {stage_id} appears more than once")
        seen.add(stage_id)
        key = entry.get("key")
        if not isinstance(key, str) or not key:
            raise ValueError(f"stage {stage_id} has no stored key")
        proof_keys[stage_id] = key
        unix_ms = entry.get("unix_ms")
        if not is_int(unix_ms) or unix_ms <= 0:
            raise ValueError(f"stage {stage_id} has no positive unix_ms")
        entry_run = entry.get("run_id")
        if entry_run != run_id:
            raise ValueError(
                f"stage {stage_id} run_id {entry_run!r} does not match the proof run "
                f"{run_id!r}"
            )

    missing = sorted(allowed - seen)
    extra = sorted(seen - allowed)
    if missing:
        raise ValueError(f"missing hidden stages: {missing}")
    if extra:
        raise ValueError(f"unlisted hidden stages: {extra}")

    journal = journal_dir / f"{run_id}.jsonl"
    if not journal.is_file():
        raise ValueError(f"missing proving journal: {journal}")
    data = journal.read_bytes()
    if sha256_bytes(data) != journal_sha:
        raise ValueError("journal_sha256 does not match the proving journal")
    try:
        text = data.decode("utf-8", errors="strict")
    except UnicodeDecodeError as error:
        raise ValueError(f"proving journal is not UTF-8: {error}")
    events = parse_journal(text, journal)
    stage_events = verify_proving_journal(events, run_id, allowed_ids, proof_keys)
    verify_later_journals(journal_dir, journal, allowed_ids, proof_keys)
    if store_dir is not None:
        verify_store(store_dir, stages, stage_events, run_id)
    return run_id, len(stages)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--proof", required=True)
    parser.add_argument("--stages", required=True)
    parser.add_argument("--app-sha", required=True)
    parser.add_argument("--runner-sha", required=True)
    parser.add_argument("--journal-dir", required=True)
    parser.add_argument(
        "--store-dir",
        default=None,
        help="stored-verdict directory; defaults to $GLANCE_GATE_STORE, then "
        "<journal-dir>/verdicts when it exists",
    )
    args = parser.parse_args()
    try:
        allowed = stage_ids(Path(args.stages))
        if not allowed:
            raise ValueError(f"{args.stages} lists no hidden stages")
        payload = parse_line(Path(args.proof))
        journal_dir = Path(args.journal_dir)
        store_dir = None
        if args.store_dir is not None:
            store_dir = Path(args.store_dir)
            if not store_dir.is_dir():
                raise ValueError(f"store dir is not a directory: {store_dir}")
        elif os.environ.get("GLANCE_GATE_STORE"):
            store_dir = Path(os.environ["GLANCE_GATE_STORE"])
            if not store_dir.is_dir():
                raise ValueError(f"GLANCE_GATE_STORE is not a directory: {store_dir}")
        else:
            default_store = journal_dir / "verdicts"
            if default_store.is_dir():
                store_dir = default_store
        run_id, count = check(
            payload,
            allowed,
            args.app_sha,
            args.runner_sha,
            journal_dir,
            store_dir,
        )
    except (OSError, ValueError) as error:
        return fail(str(error))
    print(f"PROOF_OK run={run_id} stages={count} lanes=1 slots=1")
    return 0


if __name__ == "__main__":
    sys.exit(main())
