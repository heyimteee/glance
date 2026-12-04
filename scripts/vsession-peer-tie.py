#!/usr/bin/env python3
"""Away-tier check: real peer activation makes the virtual `other_front` tie model true.

Launches the repo-owned peer by exact path, opens the visible Settings panel, activates the
peer, and compares the virtual route at a peer/Settings overlap with WindowServer. No user app
is launched, activated or focused.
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
CTL = Path(os.environ.get("VSESSION_CTL", ROOT / "tools/vsession/build/vsessionctl"))
APP = Path(os.environ.get("VSESSION_FIXED", Path.home() / "dev/glance-v13/t84/dist/Glance.app"))
PEER = Path(os.environ.get("GLANCE_PEER_APP",
                           ROOT / "tools/vsession/peer/dist/GlancePeer.app"))
OUT = Path("/tmp/opencode/glance-peer-tie.json")


def ctl(*args, timeout=25):
    result = subprocess.run([str(CTL), *map(str, args)], capture_output=True, text=True,
                            timeout=timeout)
    if result.returncode != 0:
        raise RuntimeError(f"vsessionctl {' '.join(map(str, args))}: {result.stdout}{result.stderr}")
    return json.loads(result.stdout.strip()).get("result", {})


def wait_json(path, timeout=8.0):
    end = time.time() + timeout
    while time.time() < end:
        try:
            return json.loads(path.read_text())
        except Exception:
            time.sleep(0.1)
    raise RuntimeError(f"peer did not write {path}")


def rect(frame):
    numbers = [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?", frame)]
    if len(numbers) < 4:
        raise RuntimeError(f"bad rect {frame}")
    return numbers[0], numbers[1], numbers[2], numbers[3]


def launch_peer():
    OUT.unlink(missing_ok=True)
    result = subprocess.run(["/usr/bin/open", "-n", str(PEER), "--args",
                             "--peer-out", str(OUT)], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(f"peer launch failed: {result.stdout}{result.stderr}")
    info = wait_json(OUT)
    if not info.get("ok") or info.get("bundle") != "com.heyimteee.glance.dev.peer":
        raise RuntimeError(f"peer identity/frame failed: {info}")
    return info


def main():
    approval = require_approval()
    if not approval:
        return 64
    peer = None
    try:
        ctl("start", "--app", str(APP), "--visible", "--id", "peer-tie",
            "--user-approved-away", approval, "--env", "GLANCE_VORACLE=1")
        ctl("move", 900, 8, 20, "--raw")
        time.sleep(1.8)
        ctl("click", 1146, 26, 10, "--raw")
        time.sleep(1.8)
        state = ctl("state")
        settings = [w for w in state.get("windows", [])
                    if w.get("class") == "GlanceSettingsWindow"]
        if not settings:
            raise RuntimeError("Settings did not open")
        sx, sy, sw, sh = rect(settings[0]["frame"])

        peer = launch_peer()
        time.sleep(0.7)
        px, py, pw, ph = peer["frame"]
        # AppKit frames are bottom-left; state's frame is also AppKit.
        left, right = max(sx, px), min(sx + sw, px + pw)
        top, bottom = max(sy, py), min(sy + sh, py + ph)
        if right - left < 20 or bottom - top < 20:
            raise RuntimeError(f"peer/Settings do not overlap peer={px},{py},{pw},{ph} "
                               f"settings={sx},{sy},{sw},{sh}")
        state = ctl("state")
        if not state.get("other_front"):
            raise RuntimeError(f"virtual other_front is false with peer front: {state}")
        # `route` takes WindowServer top-left coordinates.
        point_appkit = (left + (right - left) / 2, top + (bottom - top) / 2)
        point = (point_appkit[0], peer["screen_height"] - point_appkit[1])
        route = ctl("route", point[0], point[1])
        if route.get("ws_pid") != peer["pid"]:
            raise RuntimeError(f"WindowServer answer is not the peer: {route}")
        if route.get("target") not in (0, None):
            raise RuntimeError(f"same-level tie routed to our window: {route}")
        why = str(route.get("why", ""))
        if "behind" not in why and "equal" not in why:
            raise RuntimeError(f"route did not report the same-level tie: {route}")
        print(f"PEER_TIE PASS peer={peer['pid']} point={point} route={route}")
        return 0
    finally:
        ctl("stop")
        if peer and peer.get("pid"):
            subprocess.run(["/bin/kill", str(peer["pid"])], capture_output=True)
            subprocess.run(["/bin/kill", "-9", str(peer["pid"])], capture_output=True)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:
        print(f"PEER_TIE FAIL: {error}", file=sys.stderr)
        sys.exit(1)
