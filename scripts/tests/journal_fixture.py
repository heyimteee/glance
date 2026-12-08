"""Build JournalEvent JSONL records for the proof-check tests.

Keep the shapes in step with `crates/glance-gate/src/journal.rs`. These are the exact
serde encodings the runner writes: an internally tagged `kind`, schema 5 on every line,
`Verdict::Pass` as `{"verdict": "pass"}` and `StageOutcome::Pass` as `{"outcome": "pass"}`.
"""
import json

SCHEMA = 5


def run_started(run_id, stage_ids, *, mode="hidden", lanes=1, session_slots=1, time_ms=1):
    return {
        "kind": "run_started",
        "schema": SCHEMA,
        "run_id": run_id,
        "mode": mode,
        "host": {
            "os": "macos",
            "harness_protocol": 1,
            "ceilings_digest": "0" * 64,
        },
        "stage_ids": list(stage_ids),
        "preflight_ids": [],
        "deferred": [],
        "lanes": lanes,
        "session_slots": session_slots,
        "time_ms": time_ms,
    }


def stage_finished(
    run_id,
    stage_id,
    *,
    key=None,
    outcome=None,
    stored=None,
    exit=None,
    unstorable=None,
    sequence=1,
    repeats=1,
    tier="hidden",
    inputs=None,
    evidence=None,
    checks=None,
    time_ms=1,
):
    event = {
        "kind": "stage_finished",
        "schema": SCHEMA,
        "run_id": run_id,
        "stage_id": stage_id,
        "sequence": sequence,
        "tier": tier,
        "repeats": repeats,
        "inputs": [] if inputs is None else inputs,
        "recorded": False,
        "keepable": False,
        "evidence": [] if evidence is None else evidence,
        "outcome": {"outcome": "pass"} if outcome is None else outcome,
        "duration_ms": 1,
        "checks": [] if checks is None else checks,
        "real_input": False,
        "time_ms": time_ms,
    }
    if key is not None:
        event["key"] = key
    if unstorable is not None:
        event["unstorable"] = unstorable
    if stored is not None:
        event["stored"] = stored
    if exit is not None:
        event["exit"] = exit
    return event


def run_finished(run_id, *, verdict=None, exit_code=0, time_ms=2):
    return {
        "kind": "run_finished",
        "schema": SCHEMA,
        "run_id": run_id,
        "verdict": {"verdict": "pass"} if verdict is None else verdict,
        "exit_code": exit_code,
        "duration_ms": 1,
        "time_ms": time_ms,
    }


def run_note(run_id, note="unrelated journal", time_ms=1):
    return {
        "kind": "run_note",
        "schema": SCHEMA,
        "run_id": run_id,
        "note": note,
        "time_ms": time_ms,
    }


# `run::USER_INPUT_INVALID`, the only reason `proved.rs` accepts on an earlier attempt.
USER_INPUT_INVALID = "real user input moved the cursor or changed the front app"


def user_input_check(
    check_id="real_cursor_unchanged",
    *,
    source="detector",
    attribution="user",
    ok=False,
    real_events=2,
):
    """The exact `CheckObservation` the scenario writes for a safety check."""
    return {
        "id": check_id,
        "ok": ok,
        "detail": {
            "attribution": attribution,
            "real_events": real_events,
            "user_input_source": source,
        },
    }


def stage_attempt(
    run_id,
    stage_id,
    *,
    attempt=1,
    sequence=1,
    reason=USER_INPUT_INVALID,
    checks=None,
    duration_ms=1,
    time_ms=1,
):
    """The exact `JournalEvent::StageAttempt` serde encoding.

    `StageOutcome` is internally tagged with `outcome`, so `Invalid` is
    `{"outcome": "invalid", "reason": ...}` — not `{"kind": "invalid", ...}`.
    """
    return {
        "kind": "stage_attempt",
        "schema": SCHEMA,
        "run_id": run_id,
        "stage_id": stage_id,
        "sequence": sequence,
        "attempt": attempt,
        "outcome": {"outcome": "invalid", "reason": reason},
        "checks": [user_input_check()] if checks is None else checks,
        "duration_ms": duration_ms,
        "time_ms": time_ms,
    }


def render(events):
    return "".join(
        json.dumps(event, separators=(",", ":")) + "\n" for event in events
    )


def proof_journal(run_id, stage_keys, *, lanes=1, session_slots=1, mode="hidden",
                  outcomes=None, stored=None, run_verdict=None, exit_code=0):
    """A fresh passing journal for `(stage_id, key_or_none)` pairs."""
    pairs = list(stage_keys)
    events = [
        run_started(
            run_id,
            [stage_id for stage_id, _key in pairs],
            mode=mode,
            lanes=lanes,
            session_slots=session_slots,
        )
    ]
    for sequence, (stage_id, key) in enumerate(pairs, 1):
        events.append(
            stage_finished(
                run_id,
                stage_id,
                key=key,
                unstorable=None if key is not None else "not storable",
                sequence=sequence,
                outcome=(outcomes or {}).get(stage_id),
                stored=(stored or {}).get(stage_id),
            )
        )
    events.append(run_finished(run_id, verdict=run_verdict, exit_code=exit_code))
    return render(events)
