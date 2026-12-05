#!/usr/bin/env python3
"""Away-tier check: real peer activation makes the virtual `other_front` tie model true.

Launches the repo-owned peer by exact path, opens the visible Settings panel, activates the
peer, and compares the virtual route at a peer/Settings overlap with WindowServer. No user app
is launched, activated or focused.
"""

import json
import os
import plistlib
import re
import subprocess
import sys
import time
from pathlib import Path

def hid_idle():
    text = subprocess.run(["/usr/sbin/ioreg", "-c", "IOHIDSystem"],
                          capture_output=True, text=True).stdout
    match = re.search(r'"HIDIdleTime"\s*=\s*(\d+)', text)
    return int(match.group(1)) / 1_000_000_000.0 if match else 0.0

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
    result = subprocess.run([str(CTL), *map(str, args)], capture_output=True, text=True,
                            timeout=timeout)
    if result.returncode != 0:
        raise RuntimeError(f"vsessionctl {' '.join(map(str, args))}: {result.stdout}{result.stderr}")
    data = json.loads(result.stdout.strip())
    return data.get("result", data)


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
    peer_path = PEER.resolve()
    root = (Path.home() / "dev/glance-v13").resolve()
    if root not in peer_path.parents or peer_path.suffix != ".app":
        raise RuntimeError(f"peer path outside approved root: {peer_path}")
    plist = peer_path / "Contents/Info.plist"
    with plist.open("rb") as handle:
        bundle = plistlib.load(handle).get("CFBundleIdentifier", "")
    if bundle != "com.heyimteee.glance.dev.peer":
        raise RuntimeError(f"peer bundle mismatch: {bundle}")
    ctl("peer-stop")
    time.sleep(0.2)
    OUT.unlink(missing_ok=True)
    peer_args = ["--peer-out", str(OUT)]
    if os.environ.get("GLANCE_PEER_ORIGIN"):
        peer_args += ["--peer-origin", os.environ["GLANCE_PEER_ORIGIN"]]
    if os.environ.get("GLANCE_PEER_LEVEL"):
        peer_args += ["--peer-level", os.environ["GLANCE_PEER_LEVEL"]]
    peer_bin = peer_path / "Contents/MacOS" / plistlib.loads(plist.read_bytes())["CFBundleExecutable"]
    print("PEER_ARGS", peer_args, flush=True)
    subprocess.Popen([str(peer_bin), *peer_args],
                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    info = wait_json(OUT)
    print("PEER_INFO", info, flush=True)
    if not info.get("ok") or info.get("bundle") != "com.heyimteee.glance.dev.peer":
        raise RuntimeError(f"peer identity/frame failed: {info}")
    return info


def main():
    approval = require_approval()
    if not approval:
        return 64
    hidden = os.environ.get("PEER_TIE_HIDDEN") == "1"
    start_idle = hid_idle()
    start_events = 0
    peer = None
    try:
        start_args = ["start", "--app", str(APP), "--id", "peer-tie",
                      "--env", "GLANCE_VORACLE=1"]
        if not hidden:
            start_args[3:3] = ["--visible", "--user-approved-away", approval]
            os.environ["GLANCE_USER_APPROVED_AWAY"] = approval
        if os.environ.get("GLANCE_SETTINGS_ABOVE_DISCORD"):
            start_args += ["--env", "GLANCE_SETTINGS_ABOVE_DISCORD=1"]
        ctl(*start_args)
        start_events = real_input_events()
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
        normal = ctl("cmd", "normal-window")
        time.sleep(0.2)

        peer = launch_peer()
        activation = ctl("peer-activate")
        time.sleep(0.7)
        front = ctl("focus")
        print(f"PEER_TIE activation={activation} front={front} peer={peer['pid']}")
        if front.get("front_pid") != peer["pid"]:
            raise RuntimeError(f"peer did not become front: {front}")
        px, py, pw, ph = peer["frame"]
        # The harness normal-level window and peer overlap outside the bottom-left Settings.
        click_appkit = (px + pw - 20, py + ph - 20)
        click_top = (click_appkit[0], peer["screen_height"] - click_appkit[1])
        start_events = real_input_events()
        # AppKit frames are bottom-left; state's frame is also AppKit.
        left, right = max(sx, px), min(sx + sw, px + pw)
        top, bottom = max(sy, py), min(sy + sh, py + ph)
        if right - left < 20 or bottom - top < 20:
            raise RuntimeError(f"peer/Settings do not overlap peer={px},{py},{pw},{ph} "
                               f"settings={sx},{sy},{sw},{sh}")
        state = ctl("state")
        print(f"PEER_TIE state={state}")
        if not state.get("other_front"):
            raise RuntimeError(f"virtual other_front is false with peer front: {state}")
        # `route` takes WindowServer top-left coordinates.
        point_appkit = click_appkit  # peer/normal overlap outside Settings
        point = (point_appkit[0], peer["screen_height"] - point_appkit[1])
        route = ctl("route", point[0], point[1])
        model = route.get("model", {})
        if model.get("ws_pid") != peer["pid"]:
            raise RuntimeError(f"WindowServer answer is not the peer: {route}")
        if model.get("target") not in (0, None):
            raise RuntimeError(f"same-level tie routed to our window: {route}")
        why = str(model.get("why", ""))
        if "behind" not in why and "equal" not in why:
            raise RuntimeError(f"route did not report the same-level tie: {route}")
        if real_input_events() > start_events:
            raise RuntimeError("real user input during peer tie")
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
