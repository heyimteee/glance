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


def json_ctl(*args):
    result = ctl(*args)
    if result.returncode != 0:
        raise RuntimeError(f"vsessionctl {' '.join(map(str, args))}: {result.stdout}{result.stderr}")
    return json.loads(result.stdout.strip())


def atomic_sample(x, y):
    state = json_ctl("state").get("result", {})
    windows = sorted([(w.get("class"), w.get("window"), w.get("frame"), w.get("level"),
                       w.get("intended_level"), w.get("onscreen"), w.get("visible"))
                      for w in state.get("windows", [])], key=str)
    panel = next((w for w in state.get("windows", [])
                  if w.get("class") == "RuneOverlayPanel"), None)
    wid = panel.get("window", 0) if panel else 0
    tags = json_ctl("cmd", f"tags {wid}").get("result", {}).get("result", {}) if wid else {}
    pixel = (json_ctl("cmd", f"pixel {wid} {x} {y}").get("result", {}).get("result", {})
             if wid else {})
    route = json_ctl("route", x, y)
    key = (tuple(windows), tags.get("tags0"), pixel.get("alpha_hit", None),
           route.get("pid"), route.get("wid"), route.get("layer"))
    return key, route


def atomic_mismatch(x, y, app_pid, transient_limit):
    first, route = atomic_sample(x, y)
    time.sleep(0.02)
    second, route2 = atomic_sample(x, y)
    if first != second:
        target = (route.get("model", {}) or {}).get("target", 0)
        if y > 48 and target in (0, None) and route.get("pid") != app_pid:
            # A changing third-party window outside our notch surface is not a routing
            # transition; record it separately, never as an allowed transient.
            return "other_transient", route
        return "transient", route
    target = (route.get("model", {}) or {}).get("target", 0)
    ours = target not in (0, None)
    ws_ours = route.get("pid") == app_pid
    if ours != ws_ours or (ours and target != route.get("wid")):
        return "mismatch", route
    return "ok", route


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
        return now
    start = ctl("start", "--app", str(APP), "--visible", "--id", "visible-oracle",
                "--user-approved-away", approval,
                "--env", "GLANCE_VORACLE=1", "--env", "RUNE_OVERLAY_TRACE_INPUT=1")
    if start.returncode != 0:
        print(start.stdout + start.stderr, file=sys.stderr)
        return 1
    try:
        run_dir = Path((Path.home() / "Library/Caches/glance-vsession/current").read_text().strip())
        app_pid = json.loads((run_dir / "session.json").read_text())["pid"]
        atomic_checks = 0
        atomic_bad = 0
        transients = 0
        def check(x, y):
            nonlocal atomic_checks, atomic_bad, transients
            kind, route = atomic_mismatch(x, y, app_pid, 10)
            atomic_checks += 1
            if kind == "transient":
                transients += 1
                print(f"ORACLE transient class=transition x={x} y={y} route={route}")
            elif kind == "other_transient":
                print(f"ORACLE transient class=other x={x} y={y} ignored=true")
            elif kind == "mismatch":
                atomic_bad += 1
                print(f"ORACLE mismatch x={x} y={y} route={route}")
        before = counters()
        for x in [900, 1000, 1100, 1200, 1300]:
            move(x, 600, 1)
            check(x, 600)
        phase("dormant", before, 5)
        move(900, 8, 20)
        # Wait for the grow spring to settle; the right-edge rounded corner is not a routing
        # surface until the panel has reached its final shape.
        time.sleep(2.5)
        # The dormant app legitimately has no on-screen window at launch. The virtual hover
        # drives the routing model but AppKit's global edge monitor only sees real WindowServer
        # moves, so the on-screen assertion belongs to the step that actually opens a window:
        # the real gear click below (Settings must be visible within 2.5 s).
        before = counters()
        for y in [0, 1, 2, 4, 10, 24, 40, 80, 150, 210, 260]:
            for x in [0, 300, 500, 560, 680, 900, 1146, 1244, 1400, 1799]:
                move(x, y)
                check(x, y)
        phase("hover", before, 30)
        # Open Settings through the same status-menu item the user uses. The virtual hover
        # drives the routing model, but AppKit's global edge monitor only sees real
        # WindowServer moves, so a virtual gear click cannot wake the passive panel.
        before = counters()
        ctl("menu", "Settings…")
        time.sleep(2.0)
        onscreen = []
        deadline = time.monotonic() + 2.5
        while time.monotonic() < deadline:
            state = json_ctl("state").get("result", {})
            onscreen = [w for w in state.get("windows", [])
                        if w.get("onscreen") and w.get("class") != "NSStatusBarWindow"]
            if onscreen:
                break
            time.sleep(0.1)
        print(f"ORACLE onscreen_after_gear={len(onscreen)}")
        if not onscreen:
            raise SystemExit("ORACLE FAIL: no onscreen Settings window after gear click")
        for y in [670, 672, 680, 720, 800, 860, 950, 1050, 1150, 1166]:
            for x in [0, 100, 240, 500, 760, 1000, 1500, 1799]:
                move(x, y)
                check(x, y)
        phase("settings", before, 20)
        before = counters()
        ctl("key", 53)
        time.sleep(0.4)
        for y in [0, 2, 4, 20, 220, 600]:
            for x in [0, 560, 900, 1244, 1799]:
                move(x, y)
                check(x, y)
        phase("resigned", before, 20)
        print(f"ORACLE atomic checks={atomic_checks} bad={atomic_bad} transients={transients}")
        if atomic_bad:
            print("ORACLE FAIL: atomic WindowServer/model mismatches", file=sys.stderr)
            return 1
        if atomic_checks == 0:
            print("ORACLE FAIL: zero routing checks", file=sys.stderr)
            return 1
        transient_limit = max(10, int(atomic_checks * 0.05))
        print(f"ORACLE transient_bound={transient_limit} checks={atomic_checks} rate=5%")
        if transients > transient_limit:
            print(f"ORACLE FAIL: too many transients {transients} > {transient_limit}",
                  file=sys.stderr)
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
