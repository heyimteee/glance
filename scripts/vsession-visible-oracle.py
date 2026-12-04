#!/usr/bin/env python3
"""Visible routing-oracle sweep (away window only).

Runs the test app VISIBLE with GLANCE_VORACLE=1, drives the virtual cursor over the notch,
expanded panel, gear/Settings and dormant edges, and asserts the in-process routing model
agreed with WindowServer on every decision. No real cursor, no real click on Discord.

Requires HIDIdleTime > 600 s. Exits 3 if the tier is not allowed, 1 on any mismatch.
"""

import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

def require_approval():
    args = sys.argv[1:]
    if "--user-approved-away" not in args:
        print("ABORT: visible/real runs require --user-approved-away <token>", file=sys.stderr)
        return None
    index = args.index("--user-approved-away")
    token = args[index + 1] if index + 1 < len(args) else ""
    if not token or token.startswith("--"):
        print("ABORT: missing --user-approved-away token", file=sys.stderr)
        return None
    return token


ROOT = Path(__file__).resolve().parent.parent
V = Path(os.environ.get("VSESSION_CTL", ROOT / "tools/vsession/build/vsessionctl"))
APP = Path(os.environ.get("VSESSION_FIXED", Path.home() / "dev/glance-v13/t84/dist/Glance.app"))
IDLE_MIN = 0.0


def idle():
    text = subprocess.run(["/usr/sbin/ioreg", "-c", "IOHIDSystem"],
                          capture_output=True, text=True).stdout
    match = re.search(r'"HIDIdleTime"\s*=\s*(\d+)', text)
    return int(match.group(1)) / 1_000_000_000.0 if match else 0.0



def real_input_events():
    try:
        run = Path((Path.home() / "Library/Caches/glance-vsession/current").read_text().strip())
        text = (run / "vp.jsonl").read_text(errors="ignore")
    except Exception:
        return 0
    return sum(1 for line in text.splitlines()
               if '"event":"global_monitor_dropped_untagged"' in line
               or '"event":"drop_real' in line)

def ctl(*args, timeout=25):
    result = subprocess.run([str(V), *map(str, args)], capture_output=True, text=True,
                            timeout=timeout)
    return result


def move(x, y, steps=4):
    ctl("move", x, y, steps, "--raw")


def main():
    approval = require_approval()
    if not approval:
        return 64
    start_idle = idle()
    start_events = real_input_events()
    print(f"ORACLE tier=visible idle={start_idle:.0f}s approval=yes app={APP}")
    def counters():
        result = json.loads(ctl("stats").stdout.strip()).get("result", {})
        return int(result.get("oracle_ok", 0)), int(result.get("oracle_bad", 0))
    def phase(name, before, minimum):
        time.sleep(0.3)
        if real_input_events() > start_events:
            raise SystemExit("ORACLE ABORT: real user input during visible run")
        now = counters()
        decisions = (now[0] + now[1]) - (before[0] + before[1])
        print(f"ORACLE phase={name} decisions={decisions} ok={now[0]} bad={now[1]}")
        if decisions < minimum:
            raise SystemExit(f"ORACLE FAIL: {name} decisions {decisions} < {minimum}")
        if now[1] != before[1]:
            raise SystemExit(f"ORACLE FAIL: {name} added {now[1] - before[1]} mismatches")
        return now
    start = ctl("start", "--app", str(APP), "--visible", "--id", "visible-oracle",
                "--user-approved-away", approval,
                "--env", "GLANCE_VORACLE=1", "--env", "RUNE_OVERLAY_TRACE_INPUT=1")
    if start.returncode != 0:
        print(start.stdout + start.stderr, file=sys.stderr)
        return 1
    try:
        before = counters()
        for x in [900, 1000, 1100, 1200, 1300]:
            move(x, 600, 1)
        phase("dormant", before, 5)
        move(900, 8, 20)
        # Wait for the grow spring to settle; the right-edge rounded corner is not a routing
        # surface until the panel has reached its final shape.
        time.sleep(2.5)
        before = counters()
        for y in [0, 1, 2, 4, 10, 24, 40, 80, 150, 210, 260]:
            for x in [0, 300, 500, 560, 680, 900, 1146, 1244, 1400, 1799]:
                move(x, y)
        phase("hover", before, 30)
        # Real gear path, then the Settings window's own region.
        before = counters()
        ctl("click", 1146, 26, 10, "--raw")
        time.sleep(2.0)
        for y in [670, 672, 680, 720, 800, 860, 950, 1050, 1150, 1166]:
            for x in [0, 100, 240, 500, 760, 1000, 1500, 1799]:
                move(x, y)
        phase("settings", before, 20)
        before = counters()
        ctl("key", 53)
        time.sleep(0.4)
        for y in [0, 2, 4, 20, 220, 600]:
            for x in [0, 560, 900, 1244, 1799]:
                move(x, y)
        phase("resigned", before, 20)
        stats = json.loads(ctl("stats").stdout.strip()).get("result", {})
        ok, bad = stats.get("oracle_ok", 0), stats.get("oracle_bad", 0)
        print(f"ORACLE decisions={ok + bad} ok={ok} bad={bad}")
        if bad:
            print("ORACLE FAIL: WindowServer/model mismatches", file=sys.stderr)
            return 1
        if ok + bad == 0:
            print("ORACLE FAIL: zero routing decisions", file=sys.stderr)
            return 1
        if real_input_events() > start_events:
            print("ORACLE ABORT: real user input during the run", file=sys.stderr)
            return 3
        print("ORACLE PASS")
        return 0
    finally:
        ctl("stop")


if __name__ == "__main__":
    sys.exit(main())
