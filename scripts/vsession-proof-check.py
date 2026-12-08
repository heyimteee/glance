#!/usr/bin/env python3
"""Strictly check the `GLANCE_PROOF` line printed by `glance-gate proved`.

The visible-only final must not accept "some program exited 0 and printed something". The line
must be exactly one `GLANCE_PROOF {json}`, schema 1, one run id, one serial lane and one session
slot, the app and runner hashes the final measured, and exactly the hidden stages in
`scripts/glance-proof-stages.txt` (including soak.chained-10). The proving journal's SHA-256 must
match `journal_sha256`; a proof that cannot name a readable journal is refused.

Run: scripts/vsession-proof-check.py --proof FILE --stages FILE \
        --app-sha SHA256 --runner-sha SHA256 --journal-dir DIR
"""
import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

HEX64 = re.compile(r"^[0-9a-f]{64}$")
MAX_PROOF_BYTES = 1 << 20


def fail(message: str) -> int:
    print(f"PROOF FAIL: {message}", file=sys.stderr)
    return 1


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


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
        payload = json.loads(line[len("GLANCE_PROOF "):])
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


def require_int(payload, key, expected=None):
    value = payload.get(key)
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValueError(f"{key} is not an integer")
    if expected is not None and value != expected:
        raise ValueError(f"{key} is {value}, expected {expected}")
    return value


def check(payload, allowed_ids, app_sha, runner_sha, journal_dir):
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
    seen = set()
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
        unix_ms = entry.get("unix_ms")
        if isinstance(unix_ms, bool) or not isinstance(unix_ms, int) or unix_ms <= 0:
            raise ValueError(f"stage {stage_id} has no positive unix_ms")
        if "run_id" in entry and entry["run_id"] != run_id:
            raise ValueError(f"stage {stage_id} names a second run id")

    missing = sorted(allowed - seen)
    extra = sorted(seen - allowed)
    if missing:
        raise ValueError(f"missing hidden stages: {missing}")
    if extra:
        raise ValueError(f"unlisted hidden stages: {extra}")

    journal = journal_dir / f"{run_id}.jsonl"
    if not journal.is_file():
        raise ValueError(f"missing proving journal: {journal}")
    actual = sha256(journal)
    if actual != journal_sha:
        raise ValueError("journal_sha256 does not match the proving journal")
    return run_id, len(stages)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--proof", required=True)
    parser.add_argument("--stages", required=True)
    parser.add_argument("--app-sha", required=True)
    parser.add_argument("--runner-sha", required=True)
    parser.add_argument("--journal-dir", required=True)
    args = parser.parse_args()
    try:
        allowed = stage_ids(Path(args.stages))
        if not allowed:
            raise ValueError(f"{args.stages} lists no hidden stages")
        payload = parse_line(Path(args.proof))
        run_id, count = check(
            payload,
            allowed,
            args.app_sha,
            args.runner_sha,
            Path(args.journal_dir),
        )
    except (OSError, ValueError) as error:
        return fail(str(error))
    print(f"PROOF_OK run={run_id} stages={count} lanes=1 slots=1")
    return 0


if __name__ == "__main__":
    sys.exit(main())
