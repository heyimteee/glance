#!/usr/bin/env python3
"""Settled overlay-input observation for the virtual-session harness (REG-T151-1).
Why this exists
---------------
Rune prints the `source=regions` trace line from `Panel::set_regions` **before** the
`observe()` call that applies the new hit region:

    if !self.pointer.set_regions(regions, visible, now) { return; }
    self.pointer.trace(&self.panel, "regions", None);          // ignore= is the PREVIOUS flag
    if visible { self.pointer.observe(&self.panel, None); }    // flips ignore here

So the `ignore=` field on the last `source=regions` line is not the settled panel flag. When
the silhouette's hit region changes once (the first visible frame already carries the expanded
silhouette), that one line can say `ignore=true` while the panel accepts the pointer
immediately afterwards; when the spring publishes per-frame regions, the last line happens to
read `ignore=false` because the previous frame's observe already flipped it. Comparing those
lines races the redraw, and comparing them to each other can even PASS while both are stale.

The settled state is read from the panel itself through the harness seam: `vsessionctl state`
reports the overlay window's `ignores_mouse`. The module waits for a *fresh* product
`reason=expanded` hover decision (newer than a mark taken before the entry; the fast path emits
no grow-spring wake line) plus a quiet region/flag window, then judges the pointer acceptance
and compares the settled observations. `GLANCE_WAKE_TRACE` stays enabled for the wake timing
and diagnostics.

The `ignore=` field of the region trace is recorded as `trace_ignore` for diagnostics only;
it is never compared.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

OVERLAY_CLASS = "RuneOverlayPanel"
DEFAULT_DEADLINE = 10.0
DEFAULT_STABLE = 0.3
DEFAULT_POLL = 0.05
FRAME_TOLERANCE = 0.6

_NUMBER = r"-?\d+(?:\.\d+)?"
_REGION_RE = re.compile(r"regions=(\[[^\n]*\])\s*$")
_REGION_ITEM_RE = re.compile(r"\[([^\[\]]+)\]")
_LOCAL_RE = re.compile(rf"local=\(({_NUMBER}),\s*({_NUMBER})\)")
_FRAME_RE = re.compile(
    rf"frame=CGRect \{{ origin: CGPoint \{{ x: ({_NUMBER}), y: ({_NUMBER}) \}}, "
    rf"size: CGSize \{{ width: ({_NUMBER}), height: ({_NUMBER}) \}} \}}"
)
_IGNORE_RE = re.compile(r"ignore=(true|false)")
_NUMBERS_RE = re.compile(_NUMBER)


class SettleError(RuntimeError):
    """The settled state could not be observed within the deadline."""


@dataclass(frozen=True)
class RegionsTrace:
    frame: tuple
    local: tuple
    trace_ignore: bool
    regions: tuple
    raw: str


@dataclass(frozen=True)
class OverlayState:
    frame: tuple
    ignores_mouse: bool
    cursor_local: tuple
    geometry: str


@dataclass(frozen=True)
class Sample:
    """One poll of the trace, the wake stages and the panel seam."""

    at: float
    trace: RegionsTrace | None
    wake: dict
    overlay: OverlayState | None
    hover: str
    expanded_at: float | None = None
    error: str = ""


@dataclass(frozen=True)
class Observation:
    run_dir: str
    frame: tuple
    regions: tuple
    trace_ignore: bool
    ignores_mouse: bool
    cursor_local: tuple
    pointer_inside: bool
    geometry: str
    hover: str
    wake: dict
    settled_s: float

    def to_json(self):
        return {
            "run_dir": self.run_dir,
            "frame": list(self.frame),
            "regions": [list(region) for region in self.regions],
            "trace_ignore": self.trace_ignore,
            "ignores_mouse": self.ignores_mouse,
            "cursor_local": list(self.cursor_local),
            "pointer_inside": self.pointer_inside,
            "geometry": self.geometry,
            "hover": self.hover,
            "wake": self.wake,
            "settled_s": self.settled_s,
        }

    @classmethod
    def from_json(cls, data):
        return cls(
            run_dir=data["run_dir"],
            frame=tuple(data["frame"]),
            regions=tuple(tuple(region) for region in data["regions"]),
            trace_ignore=data["trace_ignore"],
            ignores_mouse=data["ignores_mouse"],
            cursor_local=tuple(data["cursor_local"]),
            pointer_inside=data["pointer_inside"],
            geometry=data["geometry"],
            hover=data["hover"],
            wake=data["wake"],
            settled_s=data["settled_s"],
        )


def _numbers(text):
    return tuple(float(value) for value in _NUMBERS_RE.findall(text))


def parse_region_line(line):
    """Parses one `overlay-input source=regions` line, or None when it is not one."""
    if not line or "overlay-input source=" not in line:
        return None
    frame = _FRAME_RE.search(line)
    local = _LOCAL_RE.search(line)
    ignore = _IGNORE_RE.search(line)
    regions = _REGION_RE.search(line)
    if not (frame and local and ignore and regions):
        return None
    rects = []
    for item in _REGION_ITEM_RE.findall(regions.group(1)):
        values = _numbers(item)
        if len(values) != 4:
            return None
        rects.append(values)
    return RegionsTrace(
        frame=tuple(float(frame.group(index)) for index in range(1, 5)),
        local=(float(local.group(1)), float(local.group(2))),
        trace_ignore=ignore.group(1) == "true",
        regions=tuple(rects),
        raw=line,
    )


def last_region_trace(run_dir):
    path = Path(run_dir) / "app.log"
    try:
        lines = path.read_text(errors="ignore").splitlines()
    except FileNotFoundError:
        return None
    for line in reversed(lines):
        if "source=regions" not in line:
            continue
        parsed = parse_region_line(line)
        if parsed is not None:
            return parsed
    return None


def last_wake_trace(run_dir):
    path = Path(run_dir) / "app.log"
    try:
        lines = path.read_text(errors="ignore").splitlines()
    except FileNotFoundError:
        return {}
    line = next((item for item in reversed(lines) if item.startswith("GLANCE_WAKE_TRACE")), None)
    if line is None:
        return {}
    wake = {}
    for token in line.split()[1:]:
        if "=" not in token:
            continue
        key, value = token.split("=", 1)
        try:
            wake[key] = float(value)
        except ValueError:
            wake[key] = value
    return wake


def hover_events(run_dir):
    """Returns `(t, field)` for every hover decision, rotated file first."""
    path = Path(run_dir) / "session.json"
    info = json.loads(path.read_text())
    logs = Path(info["dataDir"]) / "Logs"
    events = []
    for name in ("Glance.log.1", "Glance.log"):
        log = logs / name
        if not log.exists():
            continue
        for line in log.read_text(errors="ignore").splitlines():
            if " code=hover.decision " not in line:
                continue
            stamp = re.search(r"(?:^|\s)t=(\d+)", line)
            events.append((
                float(stamp.group(1)) if stamp else 0.0,
                re.sub(r"^.* code=hover\.decision ", "", line),
            ))
    return events


def hover_fields(run_dir):
    return [field for _, field in hover_events(run_dir)]


def hover_mark(run_dir):
    """The newest hover-decision stamp; a later `reason=expanded` is this hover's."""
    return max((stamp for stamp, _ in hover_events(run_dir)), default=0.0)


# Rune's hidden source window (winit's NSWindow behind the overlay panel) is never on screen in
# real use: 10/10 non-hidden launches in a Stage session showed it ordered out (onscreen=false)
# at a fixed menu-bar-constrained origin, while the panel sat flush at the top. The hidden tier
# keeps it ordered in, where AppKit's menu-bar constraint lands it at either origin depending on
# timing (1 in 12 clean Stage runs; more with a foreground system prompt), so its frame says
# nothing about the product and is left out of the geometry comparison. The panel and every other
# window are still compared.
OFFSCREEN_SOURCE_CLASSES = {"WinitWindow"}


def parse_state_result(result):
    """Returns the settled overlay window from a `vsessionctl state` result."""
    windows = result.get("windows") or []
    overlay = next(
        (window for window in windows
         if window.get("class") == OVERLAY_CLASS and int(window.get("window", 0)) < 2**32),
        None,
    )
    if overlay is None:
        return None
    frame = _numbers(str(overlay.get("frame", "")))
    if len(frame) != 4:
        return None
    lines = []
    for window in windows:
        if int(window.get("window", 0)) >= 2**32:
            continue
        if window.get("class") in OFFSCREEN_SOURCE_CLASSES:
            continue
        lines.append(
            "{} {} visible={} alpha={}".format(
                window.get("class"), window.get("frame"),
                window.get("visible"), window.get("alpha"),
            )
        )
    cursor = _numbers(str(result.get("cursor", "")))
    local = None
    if len(cursor) == 2:
        local = (cursor[0] - frame[0], frame[1] + frame[3] - cursor[1])
    return OverlayState(
        frame=frame,
        ignores_mouse=bool(overlay.get("ignores_mouse")),
        cursor_local=local,
        geometry="\n".join(sorted(lines)),
    )


def state_result(ctl, run_dir):
    result = subprocess.run(
        [str(ctl), "state", "--session", str(run_dir)],
        capture_output=True, text=True, timeout=15,
    )
    if result.returncode != 0:
        raise SettleError(
            "vsessionctl state failed: {}".format((result.stdout + result.stderr).strip())
        )
    document = json.loads(result.stdout)
    if document.get("ok") is False:
        raise SettleError("vsessionctl state reported: {}".format(document.get("error")))
    return document.get("result", document)


def point_inside(regions, point):
    if point is None:
        return False
    x, y = point
    return any(rx <= x < rx + rw and ry <= y < ry + rh for rx, ry, rw, rh in regions)


class SettleTracker:
    """Turns a stream of samples into one settled observation, or raises at the deadline.

    A real acceptance bug (the expanded notch leaving `ignores_mouse=true`) still settles:
    the flag stops changing and `compare` then rejects it. A notch that keeps changing
    regions or flipping the flag until the deadline never settles.
    """

    def __init__(self, stable=DEFAULT_STABLE, since=0.0):
        self.stable = stable
        self.since = since
        self.last_key = None
        self.last_change = None
        self.last_seen = "no state sample"

    def feed(self, sample):
        if sample.error:
            self.last_seen = sample.error
            self.last_key = None
            return None
        if sample.trace is None:
            self.last_seen = "no Rune source=regions trace line"
            self.last_key = None
            return None
        if sample.overlay is None:
            self.last_seen = "vsessionctl state has no {} window".format(OVERLAY_CLASS)
            self.last_key = None
            return None
        # The monitor logs `reason=expanded` when the hover decision opens the notch. Require
        # one newer than the pre-entry mark: a historical expansion from launch must not let a
        # notch that collapsed and failed to re-expand look settled. The fast path has no grow
        # spring and therefore no wake-settled line, so the decision itself is the signal.
        expanded = (sample.expanded_at is not None
                    and (self.since <= 0.0 or sample.expanded_at > self.since))
        if not expanded:
            self.last_seen = (
                "this hover did not expand the notch: no hover.decision reason=expanded "
                "newer than t={:.0f} (newest expanded t={}, wake={})".format(
                    self.since,
                    "none" if sample.expanded_at is None else "{:.0f}".format(sample.expanded_at),
                    sample.wake or "no line",
                )
            )
            self.last_key = None
            return None
        key = (sample.trace.raw, sample.overlay.frame, sample.overlay.ignores_mouse)
        if key != self.last_key:
            self.last_key = key
            self.last_change = sample.at
        self.last_seen = "regions={} ignore={} frame={}".format(
            sample.trace.regions, sample.overlay.ignores_mouse, sample.overlay.frame
        )
        if sample.at - self.last_change < self.stable:
            return None
        local = (sample.overlay.cursor_local
                 if sample.overlay.cursor_local is not None else sample.trace.local)
        return Observation(
            run_dir="",
            frame=sample.trace.frame,
            regions=sample.trace.regions,
            trace_ignore=sample.trace.trace_ignore,
            ignores_mouse=sample.overlay.ignores_mouse,
            cursor_local=local,
            pointer_inside=point_inside(sample.trace.regions, local),
            geometry=sample.overlay.geometry,
            hover=sample.hover,
            wake=sample.wake,
            settled_s=sample.at - self.last_change,
        )


def wait_settled(run_dir, ctl, deadline=DEFAULT_DEADLINE, stable=DEFAULT_STABLE,
                 poll=DEFAULT_POLL, since=0.0, clock=time.monotonic, sleep=time.sleep):
    tracker = SettleTracker(stable=stable, since=since)
    started = clock()
    while clock() - started <= deadline:
        now = clock()
        try:
            trace = last_region_trace(run_dir)
            wake = last_wake_trace(run_dir)
            overlay = parse_state_result(state_result(ctl, run_dir))
            events = hover_events(run_dir)
            expanded_at = max(
                (stamp for stamp, field in events if "reason=expanded" in field), default=None
            )
            sample = Sample(
                at=now, trace=trace, wake=wake, overlay=overlay,
                hover="\n".join(field for _, field in events), expanded_at=expanded_at,
            )
        except (SettleError, ValueError, OSError, subprocess.SubprocessError) as error:
            sample = Sample(at=now, trace=None, wake={}, overlay=None, hover="", error=str(error))
        observation = tracker.feed(sample)
        if observation is not None:
            return Observation(
                run_dir=str(run_dir), frame=observation.frame, regions=observation.regions,
                trace_ignore=observation.trace_ignore,
                ignores_mouse=observation.ignores_mouse,
                cursor_local=observation.cursor_local,
                pointer_inside=observation.pointer_inside,
                geometry=observation.geometry, hover=observation.hover,
                wake=observation.wake, settled_s=now - started,
            )
        sleep(poll)
    raise SettleError(
        "no settled expanded notch within {:.1} s (last sample: {})".format(
            deadline, tracker.last_seen
        )
    )


def same_rects(left, right):
    if len(left) != len(right):
        return False
    return all(
        abs(a - b) <= FRAME_TOLERANCE
        for left_rect, right_rect in zip(left, right)
        for a, b in zip(left_rect, right_rect)
    )


def compare(all_observation, minimal_observation):
    """Compares settled states; returns human-readable failure lines (empty = pass)."""
    failures = []
    for label, observation in (("all", all_observation), ("minimal", minimal_observation)):
        if "decision=" not in observation.hover:
            failures.append("{}: no hover decisions in the diagnostic log".format(label))
        if not observation.pointer_inside:
            failures.append(
                "{}: the pointer at local={} is outside the settled hit regions {}".format(
                    label, observation.cursor_local, observation.regions
                )
            )
        if observation.ignores_mouse:
            failures.append(
                "{}: the notch does not accept the pointer after settling "
                "(RuneOverlayPanel ignores_mouse=true, local={}, regions={}, trace ignore={})".format(
                    label, observation.cursor_local, observation.regions,
                    observation.trace_ignore,
                )
            )
    if any(abs(a - b) > FRAME_TOLERANCE for a, b in
           zip(all_observation.frame, minimal_observation.frame)):
        failures.append(
            "window frame differs: {} vs {}".format(
                all_observation.frame, minimal_observation.frame
            )
        )
    if not same_rects(all_observation.regions, minimal_observation.regions):
        failures.append(
            "Rune regions differ: {} vs {}".format(
                all_observation.regions, minimal_observation.regions
            )
        )
    if all_observation.hover != minimal_observation.hover:
        failures.append("hover decision sequence differs")
    if all_observation.geometry != minimal_observation.geometry:
        failures.append("window geometry differs")
    return failures


def _print_observation(label, observation):
    print(
        "settled {}: took {:.2f} s, pointer local={} inside={}, "
        "panel ignore={} (trace ignore={} is the pre-observe sample)".format(
            label, observation.settled_s, observation.cursor_local,
            observation.pointer_inside, observation.ignores_mouse, observation.trace_ignore,
        ),
        file=sys.stderr,
    )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    observe = sub.add_parser("observe", help="wait for the settled notch and print its state")
    observe.add_argument("--dir", required=True)
    observe.add_argument("--ctl", required=True)
    observe.add_argument("--deadline", type=float, default=DEFAULT_DEADLINE)
    observe.add_argument("--stable", type=float, default=DEFAULT_STABLE)
    observe.add_argument("--label", default="run")
    observe.add_argument("--since", type=float, default=0.0)
    mark = sub.add_parser("mark", help="print the newest hover-decision stamp")
    mark.add_argument("--dir", required=True)
    compare_parser = sub.add_parser("compare", help="compare two settled observations")
    compare_parser.add_argument("--all", required=True)
    compare_parser.add_argument("--minimal", required=True)
    args = parser.parse_args(argv)

    try:
        if args.command == "observe":
            observation = wait_settled(Path(args.dir), Path(args.ctl), deadline=args.deadline,
                                       stable=args.stable, since=args.since)
            _print_observation(args.label, observation)
            print(json.dumps(observation.to_json(), sort_keys=True))
            return 0
        if args.command == "mark":
            print("{:.0f}".format(hover_mark(Path(args.dir))))
            return 0
        left = Observation.from_json(json.loads(Path(args.all).read_text()))
        right = Observation.from_json(json.loads(Path(args.minimal).read_text()))
        _print_observation("all", left)
        _print_observation("minimal", right)
        failures = compare(left, right)
        if failures:
            for failure in failures:
                print("FIDELITY FAIL: {}".format(failure), file=sys.stderr)
            return 1
        print(
            "settled input: both halves accept the pointer "
            "(ignore=false; the last region trace line's flag is not compared)"
        )
        return 0
    except (SettleError, OSError, ValueError, subprocess.SubprocessError) as error:
        print("FIDELITY FAIL: {}".format(error), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
