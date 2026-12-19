#!/usr/bin/env python3
"""Away-tier check: real peer activation makes the virtual `other_front` tie model true.

Launches the repo-owned peer by exact path, opens the visible Settings panel, activates the
peer, and compares the virtual route at a peer/Settings overlap with WindowServer. No user app
is launched, activated or focused. Commands go through one `vsessionctl batch` process and waits
are on readable state; the peer is ended by the exact pid this script started.
"""

import json
import os
import plistlib
import re
import select
import subprocess
import sys
import time
from pathlib import Path


def hid_idle():
    try:
        text = subprocess.run(["/usr/sbin/ioreg", "-c", "IOHIDSystem"],
                              capture_output=True, text=True).stdout
    except OSError:
        return 0.0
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
_APP_ENV = os.environ.get("VSESSION_FIXED", "")
APP = Path(_APP_ENV) if _APP_ENV else None
PEER = Path(os.environ.get("GLANCE_PEER_APP",
                           ROOT / "tools/vsession/peer/dist/GlancePeer.app"))
OUT = Path(os.environ.get("GLANCE_TMP_ROOT") or "/tmp/opencode") / "glance-peer-tie.json"


class BatchError(RuntimeError):
    pass


class Batch:
    def __init__(self, ctl_path, run_dir):
        self.run_dir = Path(run_dir)
        self.error_path = self.run_dir / "peer-batch.err"
        self.error_file = open(self.error_path, "wb")
        self.process = subprocess.Popen(
            [str(ctl_path), "batch", "--session", str(run_dir)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.error_file)
        self.buffer = b""

    def _failed(self, message):
        self.close()
        detail = ""
        try:
            detail = self.error_path.read_text(errors="ignore").strip()
        except OSError:
            pass
        if detail:
            message = f"{message}; batch stderr: {detail[-600:]}"
        return BatchError(message)

    def send(self, line, timeout=25):
        process = self.process
        if process.poll() is not None:
            raise self._failed(f"batch process is not running (exit {process.returncode})")
        try:
            process.stdin.write((line + "\n").encode())
            process.stdin.flush()
        except (BrokenPipeError, OSError, ValueError) as error:
            raise self._failed(f"batch process stopped taking commands: {error}") from error
        deadline = time.monotonic() + timeout
        while True:
            while b"\n" not in self.buffer:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise self._failed(f"batch timed out answering {line!r}")
                try:
                    ready, _, _ = select.select([process.stdout], [], [], min(remaining, 0.5))
                except (OSError, ValueError) as error:
                    raise self._failed(f"batch output closed while answering {line!r}: "
                                       f"{error}") from error
                if not ready:
                    if process.poll() is not None:
                        raise self._failed(f"batch process ended before answering {line!r}")
                    continue
                try:
                    chunk = os.read(process.stdout.fileno(), 65536)
                except OSError as error:
                    raise self._failed(f"batch output failed while answering {line!r}: "
                                       f"{error}") from error
                if not chunk:
                    code = process.wait(timeout=1)
                    raise self._failed(
                        f"batch process ended (exit {code}) before answering {line!r}")
                self.buffer += chunk
            raw, self.buffer = self.buffer.split(b"\n", 1)
            if raw.strip():
                break
        try:
            answer = json.loads(raw.decode())
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise self._failed(f"batch answered non-JSON to {line!r}: {raw[:200]!r}") from error
        if not isinstance(answer, dict):
            raise self._failed(f"batch answered a non-object to {line!r}: {answer!r}")
        if answer.get("ok") is False:
            raise BatchError(f"vsessionctl {line}: {answer.get('error', answer)}")
        return answer

    def json(self, *args, timeout=25):
        return self.send(" ".join(map(str, args)), timeout=timeout)

    def close(self):
        process = getattr(self, "process", None)
        if process is None:
            return
        try:
            if process.stdin:
                process.stdin.close()
        except OSError:
            pass
        try:
            process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            process.terminate()
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=2)
        try:
            if process.stdout:
                process.stdout.close()
        except OSError:
            pass
        try:
            self.error_file.close()
        except OSError:
            pass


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
    return json.loads(result.stdout.strip())


def current_dir():
    return Path((Path.home() / "Library/Caches/glance-vsession/current").read_text().strip())


def wait_json(path, timeout=8.0):
    end = time.time() + timeout
    while time.time() < end:
        try:
            return json.loads(path.read_text())
        except Exception:
            time.sleep(0.1)
    raise RuntimeError(f"peer did not write {path}")


def frame_height(frame):
    numbers = [float(number) for number in re.findall(r"-?\d+(?:\.\d+)?", str(frame))]
    return numbers[3] if len(numbers) >= 4 else 0.0


def wait_state(batch, predicate, deadline):
    end = time.monotonic() + deadline
    while time.monotonic() < end:
        state = batch.json("state").get("result", {})
        if predicate(state):
            return state
        time.sleep(0.05)
    return None


def wait_expanded(batch, deadline=5.0):
    def predicate(state):
        panel = next((window for window in state.get("windows", [])
                      if window.get("class") == "RuneOverlayPanel"), None)
        return bool(panel and panel.get("onscreen") and frame_height(panel.get("frame")) > 100.0)
    return wait_state(batch, predicate, deadline)


def wait_settings(batch, deadline=5.0):
    def predicate(state):
        return any(window.get("onscreen") and window.get("class") == "GlanceSettingsWindow"
                   for window in state.get("windows", []))
    return wait_state(batch, predicate, deadline)


def wait_window(batch, wid, deadline=2.0):
    def predicate(state):
        return any(window.get("window") == wid and window.get("onscreen")
                   for window in state.get("windows", []))
    return wait_state(batch, predicate, deadline)


def wait_front(batch, pid, deadline=3.0):
    def predicate(_state):
        focus = batch.json("focus")
        return focus.get("front_pid") == pid
    return wait_state(batch, predicate, deadline)


def rect(frame):
    numbers = [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?", frame)]
    if len(numbers) < 4:
        raise RuntimeError(f"bad rect {frame}")
    return numbers[0], numbers[1], numbers[2], numbers[3]


def end_peer(process):
    """Ends the exact process this script started; never a pattern or a bundle id."""
    if process is None:
        return
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass


def launch_peer(batch, peer_state):
    peer_path = PEER.resolve()
    root = (Path.home() / "dev/glance-v13").resolve()
    if root not in peer_path.parents or peer_path.suffix != ".app":
        raise RuntimeError(f"peer path outside approved root: {peer_path}")
    plist = peer_path / "Contents/Info.plist"
    with plist.open("rb") as handle:
        bundle = plistlib.load(handle).get("CFBundleIdentifier", "")
    if bundle != "com.heyimteee.glance.dev.peer":
        raise RuntimeError(f"peer bundle mismatch: {bundle}")
    running = batch.json("peer-list").get("pids", [])
    if running:
        raise RuntimeError(f"peer already running (pids {running}); refusing to kill a process "
                           "this script did not start")
    OUT.unlink(missing_ok=True)
    peer_args = ["--peer-out", str(OUT)]
    if os.environ.get("GLANCE_PEER_ORIGIN"):
        peer_args += ["--peer-origin", os.environ["GLANCE_PEER_ORIGIN"]]
    if os.environ.get("GLANCE_PEER_LEVEL"):
        peer_args += ["--peer-level", os.environ["GLANCE_PEER_LEVEL"]]
    peer_bin = peer_path / "Contents/MacOS" / plistlib.loads(plist.read_bytes())["CFBundleExecutable"]
    print("PEER_ARGS", peer_args, flush=True)
    process = subprocess.Popen([str(peer_bin), *peer_args],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    peer_state["process"] = process
    info = wait_json(OUT)
    print("PEER_INFO", info, flush=True)
    if not info.get("ok") or info.get("bundle") != "com.heyimteee.glance.dev.peer":
        raise RuntimeError(f"peer identity/frame failed: {info}")
    if int(info.get("pid", 0)) != process.pid:
        raise RuntimeError(f"peer reported pid {info.get('pid')} but this script started "
                           f"{process.pid}")
    return info


def main():
    approval = require_approval()
    if not approval:
        return 64
    if APP is None:
        print("ABORT: VSESSION_FIXED is required (the fixed .dev test app path)", file=sys.stderr)
        return 64
    hidden = os.environ.get("PEER_TIE_HIDDEN") == "1"
    start_idle = hid_idle()
    start_events = 0
    batch = None
    peer_state = {"process": None}
    try:
        start_args = ["start", "--app", str(APP), "--id", "peer-tie",
                      "--env", "GLANCE_VORACLE=1"]
        if not hidden:
            start_args[3:3] = ["--visible", "--user-approved-away", approval]
            os.environ["GLANCE_USER_APPROVED_AWAY"] = approval
        if os.environ.get("GLANCE_SETTINGS_ABOVE_DISCORD"):
            start_args += ["--env", "GLANCE_SETTINGS_ABOVE_DISCORD=1"]
        ctl(*start_args)
        batch = Batch(CTL, current_dir())
        start_events = real_input_events()
        batch.send("move 900 8 20 --raw")
        if wait_expanded(batch, 5.0) is None:
            raise RuntimeError("notch did not expand for the gear click")
        batch.send("click 1146 26 10 --raw")
        if wait_settings(batch, 5.0) is None:
            raise RuntimeError("Settings did not open")
        state = batch.json("state").get("result", {})
        settings = [w for w in state.get("windows", [])
                    if w.get("class") == "GlanceSettingsWindow"]
        if not settings:
            raise RuntimeError("Settings did not open")
        sx, sy, sw, sh = rect(settings[0]["frame"])
        normal = batch.json("cmd", "normal-window").get("result", {}).get("result", {})
        normal_window = normal.get("window", 0)
        if normal_window:
            wait_window(batch, normal_window, 2.0)

        peer = launch_peer(batch, peer_state)
        activation = batch.json("peer-activate")
        wait_front(batch, peer["pid"], 3.0)
        wait_state(batch, lambda state: bool(state.get("other_front")), 3.0)
        front = batch.json("focus")
        print(f"PEER_TIE activation={activation} front={front} peer={peer['pid']}")
        if front.get("front_pid") != peer["pid"]:
            raise RuntimeError(f"peer did not become front: {front}")
        px, py, pw, ph = peer["frame"]
        # The harness normal-level window and peer overlap outside the bottom-left Settings.
        click_appkit = (px + pw - 20, py + ph - 20)
        # AppKit frames are bottom-left; state's frame is also AppKit.
        left, right = max(sx, px), min(sx + sw, px + pw)
        top, bottom = max(sy, py), min(sy + sh, py + ph)
        if right - left < 20 or bottom - top < 20:
            raise RuntimeError(f"peer/Settings do not overlap peer={px},{py},{pw},{ph} "
                               f"settings={sx},{sy},{sw},{sh}")
        state = batch.json("state").get("result", {})
        print(f"PEER_TIE state={state}")
        if not state.get("other_front"):
            raise RuntimeError(f"virtual other_front is false with peer front: {state}")
        # `route` takes WindowServer top-left coordinates.
        point_appkit = click_appkit  # peer/normal overlap outside Settings
        point = (point_appkit[0], peer["screen_height"] - point_appkit[1])
        route = batch.json("route", point[0], point[1])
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
        if batch is not None:
            try:
                batch.close()
            except Exception:
                pass
        try:
            ctl("stop")
        except Exception as error:
            print(f"PEER_TIE stop failed: {error}", file=sys.stderr)
        end_peer(peer_state["process"])


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:
        print(f"PEER_TIE FAIL: {error}", file=sys.stderr)
        sys.exit(1)
