#!/usr/bin/env python3
"""Typed harness client: drive the Settings surface through snapshot/act/wait (ADR 0010).

This is the hidden tier's Settings consumer. It never reads logs, AX trees or `qa_*` functions:
every observation is the product-authored snapshot, and every step fails if the snapshot's
page-completeness/visibility/focus violations are non-empty. A violation names its row, so a
clipped page is a failure with `card-timing:missing` rather than a screenshot to inspect.

The client is deliberately small and stdlib-only: the product owns the protocol types and the
one invariant check in `glance-core`.
"""
from __future__ import annotations

import argparse
import json
import socket
import sys
import time
from typing import Iterable

PROTOCOL_VERSION = 1


class HarnessError(RuntimeError):
    """Transport, protocol or product error."""


def connect(path: str, timeout: float = 15.0) -> socket.socket:
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        try:
            stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            stream.settimeout(timeout)
            stream.connect(path)
            return stream
        except OSError as error:
            last = error
            time.sleep(0.05)
    raise HarnessError(f"cannot connect to harness socket {path}: {last}")


def request(stream: socket.socket, payload: dict, timeout: float = 20.0) -> dict:
    payload = {"version": PROTOCOL_VERSION, **payload}
    stream.settimeout(timeout)
    stream.sendall(json.dumps(payload, separators=(",", ":")).encode() + b"\n")
    line = _read_line(stream)
    if not line:
        raise HarnessError("harness closed the connection without a response")
    try:
        response = json.loads(line)
    except ValueError as error:
        raise HarnessError(f"invalid response JSON: {error}: {line[:200]!r}") from error
    version = response.get("version")
    if version != PROTOCOL_VERSION:
        raise HarnessError(
            f"protocol version {version!r} does not match {PROTOCOL_VERSION}"
        )
    return response


def snapshot(stream: socket.socket) -> dict:
    response = request(stream, {"op": "snapshot"})
    return _snapshot_or_raise(response, "snapshot")


def act(stream: socket.socket, action: dict) -> dict:
    response = request(stream, {"op": "act", "action": action})
    return _snapshot_or_raise(response, f"act {action.get('act', '?')}")


def wait(stream: socket.socket, predicate: dict, timeout_ms: int) -> dict:
    response = request(
        stream,
        {"op": "wait", "predicate": predicate, "timeout_ms": timeout_ms},
        timeout=timeout_ms / 1000.0 + 5.0,
    )
    return _snapshot_or_raise(response, f"wait {predicate.get('predicate', '?')}")


def _snapshot_or_raise(response: dict, step: str) -> dict:
    if not response.get("ok"):
        detail = response.get("error") or "request failed"
        snapshot = response.get("snapshot")
        if snapshot:
            detail += f"; violations={violations_text(snapshot)}"
        raise HarnessError(f"{step}: {detail}")
    snapshot = response.get("snapshot")
    if not isinstance(snapshot, dict):
        raise HarnessError(f"{step}: response has no snapshot")
    return snapshot


def _read_line(stream: socket.socket) -> str:
    chunks = bytearray()
    while True:
        byte = stream.recv(1)
        if not byte:
            break
        if byte == b"\n":
            break
        chunks.extend(byte)
    return chunks.decode("utf-8", errors="replace").strip()


def violations(snapshot: dict) -> list:
    value = snapshot.get("violations")
    return value if isinstance(value, list) else []


def violations_text(snapshot: dict) -> str:
    parts = []
    for violation in violations(snapshot):
        row = violation.get("row")
        code = violation.get("code", "?")
        parts.append(f"{row}:{code}" if row else str(code))
    return ",".join(parts) if parts else "none"


def check(snapshot_value: dict, step: str, echo=print) -> bool:
    problems = violations(snapshot_value)
    if problems:
        for violation in problems:
            echo(
                "HARNESS_VIOLATION step={} page={} row={} code={} detail={}".format(
                    step,
                    violation.get("page") or "-",
                    violation.get("row") or "-",
                    violation.get("code") or "?",
                    violation.get("detail") or "-",
                )
            )
        echo(f"HARNESS_STEP step={step} ok=false violations={violations_text(snapshot_value)}")
        return False
    echo(f"HARNESS_STEP step={step} ok=true violations=none")
    return True


def settings_scenario(stream: socket.socket, echo=print) -> tuple[bool, int]:
    """Open, switch every page, resize, close and reopen, checking after every step."""
    steps: list[tuple[str, dict]] = [
        ("initial", snapshot(stream)),
        ("open", act(stream, {"act": "open"})),
        ("wait-open", wait(stream, {"predicate": "open"}, 10_000)),
        ("media", act(stream, {"act": "show_page", "tab": "media_and_calendar"})),
        (
            "wait-media",
            wait(stream, {"predicate": "page", "tab": "media_and_calendar"}, 10_000),
        ),
        ("memory", act(stream, {"act": "show_page", "tab": "memory_and_performance"})),
        (
            "wait-memory",
            wait(stream, {"predicate": "page", "tab": "memory_and_performance"}, 10_000),
        ),
        ("general", act(stream, {"act": "show_page", "tab": "general"})),
        ("wait-general", wait(stream, {"predicate": "page", "tab": "general"}, 10_000)),
        ("resize-860x620", act(stream, {"act": "resize", "width": 860.0, "height": 620.0})),
        (
            "wait-860x620",
            wait(
                stream,
                {
                    "predicate": "size",
                    "width": 860.0,
                    "height": 620.0,
                    "tolerance": 1.0,
                },
                5_000,
            ),
        ),
        ("resize-720x500", act(stream, {"act": "resize", "width": 720.0, "height": 500.0})),
        ("close", act(stream, {"act": "close"})),
        ("wait-closed", wait(stream, {"predicate": "closed"}, 10_000)),
        ("reopen", act(stream, {"act": "reopen"})),
        ("wait-reopened", wait(stream, {"predicate": "open"}, 10_000)),
        ("close-again", act(stream, {"act": "close"})),
        ("wait-closed-again", wait(stream, {"predicate": "closed"}, 10_000)),
    ]
    for step, value in steps:
        if not check(value, step, echo=echo):
            return False, len(steps)
    return True, len(steps)


def main(argv: Iterable[str] | None = None) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--socket", required=True)
    parser.add_argument("--scenario", default="settings", choices=["settings"])
    parser.add_argument("--timeout", type=float, default=30.0)
    args = parser.parse_args(argv)
    try:
        with connect(args.socket, timeout=args.timeout) as stream:
            if args.scenario == "settings":
                passed, steps = settings_scenario(stream)
                if not passed:
                    print(f"HARNESS_FAIL scenario=settings steps={steps}")
                    return 1
                print(f"HARNESS_PASS scenario=settings steps={steps}")
                return 0
    except (HarnessError, OSError) as error:
        print(f"HARNESS_FAIL error={error}")
        return 1
    return 2


if __name__ == "__main__":
    sys.exit(main())
