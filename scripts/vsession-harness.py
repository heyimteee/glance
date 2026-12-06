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

PROTOCOL_VERSION = 4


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


# -------------------------------------------------------------------------------------------------
# Clipping reproduction explorer (REG-T105-1)
#
# The Settings clipping bug is a race: the staged build lets AppKit fit the window to its content
# between build turns, and `ensure_page` copies the placeholder scroll's transient frame once.
# The symptom is timing-dependent, so the repro is a seeded explorer over the user lifecycle:
# open, switch, resize, close, open... with delays drawn from the product's own deferred-work
# windows (0/2/5/20/24/30 ms). A seed reproduces the plan exactly; the seed that failed is the
# replay key. The explorer never reads logs: every verdict is a product-authored snapshot.
#
# Minimal failing sequence: `open` alone (a cold open can fail). Repeated runs use `close; open`
# so one process yields many fresh builds; `close` is load-bearing only for that repetition.
# Switches and resizes are optional breadth: removing them does not remove the failure.

# Delays around the product's deferred steps: immediate, 2 ms predisplay, 5 ms pane layout,
# 20 ms next-pane predisplay, 24 ms post-switch apply, 30 ms pane prebuild, and the 250 ms
# real-input pause. Values are milliseconds.
CLIPPING_DELAY_PALETTE_MS = (0, 1, 2, 5, 8, 13, 16, 21, 24, 30, 42, 60, 90, 140, 200, 250)
CLIPPING_TABS = ("media_and_calendar", "memory_and_performance", "general")
CLIPPING_SIZES = ((860.0, 620.0), (720.0, 620.0), (900.0, 500.0), (720.0, 500.0))


class SeedStream:
    """SplitMix64, so a seed selects the same delay plan on every Python version."""

    MASK = (1 << 64) - 1

    def __init__(self, seed: int):
        self.state = seed & self.MASK

    def next(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & self.MASK
        value = self.state
        value = ((value ^ (value >> 30)) * 0xBF58476D1CE4E5B9) & self.MASK
        value = ((value ^ (value >> 27)) * 0x94D049BB133111EB) & self.MASK
        return value ^ (value >> 31)

    def below(self, bound: int) -> int:
        return self.next() % bound


def _palette_delay(rng: SeedStream, max_delay_ms: int) -> int:
    options = [ms for ms in CLIPPING_DELAY_PALETTE_MS if ms <= max_delay_ms]
    if not options:
        return 0
    return options[rng.below(len(options))]


def clipping_plan(
    seed: int, cycles: int, max_delay_ms: int = 250, sequence: str = "mixed"
) -> list[dict]:
    """The exact seeded action/delay plan, so a failing run can be replayed by seed."""
    rng = SeedStream(seed)
    mixed = sequence == "mixed"
    plan: list[dict] = []
    for cycle in range(cycles):
        plan.append(
            {
                "cycle": cycle,
                "step": "open",
                "delay_ms": _palette_delay(rng, max_delay_ms),
                "action": {"act": "open"},
            }
        )
        if mixed:
            # An immediate switch right after open: the post-show page build has not finished
            # (or has not started), so `attach` must complete the page before showing it. This
            # is the minimum-delay case the page-build seam must keep green.
            tab = CLIPPING_TABS[rng.below(len(CLIPPING_TABS))]
            plan.append(
                {
                    "cycle": cycle,
                    "step": f"switch:{tab}",
                    "delay_ms": 0,
                    "action": {"act": "show_page", "tab": tab},
                }
            )
            choice = rng.below(4)
            if choice in (1, 3):
                tab = CLIPPING_TABS[rng.below(len(CLIPPING_TABS))]
                plan.append(
                    {
                        "cycle": cycle,
                        "step": f"switch:{tab}",
                        "delay_ms": _palette_delay(rng, max_delay_ms),
                        "action": {"act": "show_page", "tab": tab},
                    }
                )
            if choice in (2, 3):
                width, height = CLIPPING_SIZES[rng.below(len(CLIPPING_SIZES))]
                plan.append(
                    {
                        "cycle": cycle,
                        "step": f"resize:{int(width)}x{int(height)}",
                        "delay_ms": _palette_delay(rng, max_delay_ms),
                        "action": {"act": "resize", "width": width, "height": height},
                    }
                )
        plan.append(
            {
                "cycle": cycle,
                "step": "close",
                "delay_ms": _palette_delay(rng, max_delay_ms),
                "action": {"act": "close"},
            }
        )
    return plan


def clipping_explorer(
    stream: socket.socket,
    seed: int = 105,
    cycles: int = 24,
    max_delay_ms: int = 250,
    sequence: str = "mixed",
    echo=print,
) -> tuple[bool, int]:
    """Run the seeded open/switch/resize/close explorer, checking every snapshot."""
    plan = clipping_plan(seed, cycles, max_delay_ms, sequence)
    echo(
        "CLIPPING_PLAN seed={} cycles={} sequence={} plan={}".format(
            seed,
            cycles,
            sequence,
            json.dumps(
                [
                    {"cycle": item["cycle"], "step": item["step"], "delay_ms": item["delay_ms"]}
                    for item in plan
                ],
                separators=(",", ":"),
            ),
        )
    )
    opens = 0
    failing_opens = 0
    failing_steps = 0
    total_violations = 0
    for item in plan:
        if item["delay_ms"]:
            time.sleep(item["delay_ms"] / 1000.0)
        snapshot_value = act(stream, item["action"])
        if item["step"] == "open":
            opens += 1
        problems = violations(snapshot_value)
        if problems:
            failing_steps += 1
            total_violations += len(problems)
            if item["step"] == "open":
                failing_opens += 1
            for violation in problems:
                echo(
                    "CLIPPING_VIOLATION seed={} cycle={} step={} delay_ms={} code={} "
                    "page={} row={} detail={}".format(
                        seed,
                        item["cycle"],
                        item["step"],
                        item["delay_ms"],
                        violation.get("code") or "?",
                        violation.get("page") or "-",
                        violation.get("row") or "-",
                        violation.get("detail") or "-",
                    )
                )
        echo(
            "CLIPPING_STEP seed={} cycle={} step={} delay_ms={} ok={} violations={}".format(
                seed,
                item["cycle"],
                item["step"],
                item["delay_ms"],
                not problems,
                violations_text(snapshot_value),
            )
        )
    if failing_steps:
        echo(
            "CLIPPING_FAIL seed={} cycles={} sequence={} opens={} failing_opens={} "
            "failing_steps={} violations={}".format(
                seed,
                cycles,
                sequence,
                opens,
                failing_opens,
                failing_steps,
                total_violations,
            )
        )
        return False, opens
    echo(
        "CLIPPING_PASS seed={} cycles={} sequence={} opens={} failing_opens=0".format(
            seed, cycles, sequence, opens
        )
    )
    return True, opens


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


def page_build_scenario(stream: socket.socket, phase: str, echo=print) -> tuple[bool, int]:
    """Select/close/resize while one post-show page build is deliberately unfinished.

    The app is launched with `--harness-fault=hold-page-build:<phase>`; after the phase runs,
    the next turn is held for 400 ms. The scenario uses that window to prove that a selection
    completes the page, that a close mid-build cannot touch the reopened window, and that a
    resize mid-build is picked up by the finished page.
    """
    steps: list[tuple[str, dict]] = [
        ("initial", snapshot(stream)),
        ("open", act(stream, {"act": "open"})),
    ]
    # The first post-show page is constructed and then held before its layout/raster.
    time.sleep(0.25)
    steps.append(
        (
            "select-mid-build",
            act(stream, {"act": "show_page", "tab": "media_and_calendar"}),
        )
    )
    # The next page's build is in flight; close it and reopen a new window.
    time.sleep(0.25)
    steps.append(("close-mid-build", act(stream, {"act": "close"})))
    steps.append(("reopen", act(stream, {"act": "reopen"})))
    # Let the old held turn fire against the old generation, then resize the new window while
    # its first post-show page is held.
    time.sleep(0.65)
    steps.append(
        (
            "resize-mid-build",
            act(stream, {"act": "resize", "width": 860.0, "height": 620.0}),
        )
    )
    steps.append(
        (
            "select-after-resize",
            act(stream, {"act": "show_page", "tab": "media_and_calendar"}),
        )
    )
    steps.append(("close", act(stream, {"act": "close"})))
    for step, value in steps:
        if not check(value, f"{phase}:{step}", echo=echo):
            return False, len(steps)
    return True, len(steps)


def main(argv: Iterable[str] | None = None) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--socket", required=True)
    parser.add_argument(
        "--scenario",
        default="settings",
        choices=["settings", "clipping-explorer", "page-build"],
    )
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--seed", type=int, default=105)
    parser.add_argument("--cycles", type=int, default=24)
    parser.add_argument("--max-delay-ms", type=int, default=250)
    parser.add_argument("--sequence", default="mixed", choices=["mixed", "minimal"])
    parser.add_argument(
        "--phase", default="layout", choices=["construct", "layout", "raster"]
    )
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
            if args.scenario == "clipping-explorer":
                passed, _opens = clipping_explorer(
                    stream,
                    seed=args.seed,
                    cycles=args.cycles,
                    max_delay_ms=args.max_delay_ms,
                    sequence=args.sequence,
                )
                return 0 if passed else 1
            if args.scenario == "page-build":
                passed, steps = page_build_scenario(stream, args.phase)
                if not passed:
                    print(f"HARNESS_FAIL scenario=page-build phase={args.phase} steps={steps}")
                    return 1
                print(f"HARNESS_PASS scenario=page-build phase={args.phase} steps={steps}")
                return 0
    except (HarnessError, OSError) as error:
        print(f"HARNESS_FAIL error={error}")
        return 1
    return 2


if __name__ == "__main__":
    sys.exit(main())
