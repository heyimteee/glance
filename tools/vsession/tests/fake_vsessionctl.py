#!/usr/bin/env python3
"""A stateful stand-in for `tools/vsession/build/vsessionctl` for Linux tests.

It speaks the same single-command and `batch` protocols the real tool does. The state lives in
`$HOME/Library/Caches/glance-vsession` so the oracle, fidelity and peer-tie scripts can run
unmodified. Behaviour knobs (all environment variables) let a test make a point mismatch, make
the state change between the two samples, inject real input, or kill the batch halfway.
"""

import json
import os
import signal
import sys
import time
from pathlib import Path

APP_PID = 4242
FINDER_PID = 501
PANEL = 42
SETTINGS = 43
NORMAL = 44
SCREEN = [1800, 1169]


def base():
    return Path(os.environ["HOME"]) / "Library/Caches/glance-vsession"


def current():
    return Path((base() / "current").read_text().strip())


def session_dir(args):
    for index, argument in enumerate(args):
        if argument == "--session" and index + 1 < len(args):
            return Path(args[index + 1])
    return current()


def control_path(run):
    return Path(run) / "control.json"


def read_control(run):
    return json.loads(control_path(run).read_text())


def write_control(run, control):
    control_path(run).write_text(json.dumps(control, sort_keys=True))


def app_pid():
    return APP_PID


def inside_expanded(x, y):
    # Matches the recorded expanded hit region [[20,0,660,190]] in a 680x220 frame at x=560.
    return 580 <= x < 1240 and 0 <= y < 190


def panel_frame(control, alternate=False):
    if control.get("expanded") or alternate:
        return "{{560, 949}, {680, 220}}"
    return "{{560, 1105}, {680, 44}}"


def panel_onscreen(control, alternate=False):
    return bool(control.get("expanded") or alternate)


def state_for(run, control):
    alternate = False
    if os.environ.get("FAKE_TRANSIENT_MODE") == "alternate" and control.get("moves", 0) > 10:
        control["state_calls"] = control.get("state_calls", 0) + 1
        alternate = control["state_calls"] % 2 == 0
    windows = [{
        "window": PANEL,
        "class": "RuneOverlayPanel",
        "visible": True,
        "onscreen": panel_onscreen(control, alternate),
        "occlusion": panel_onscreen(control, alternate),
        "level": 3,
        "intended_level": 3,
        "alpha": 1.0 if panel_onscreen(control, alternate) else 0.0,
        "opaque": False,
        "ignores_mouse": False,
        "key": False,
        "main": False,
        "frame": panel_frame(control, alternate),
    }]
    if control.get("settings"):
        windows.append({
            "window": SETTINGS,
            "class": "GlanceSettingsWindow",
            "visible": True,
            "onscreen": True,
            "occlusion": True,
            "level": 0,
            "intended_level": 0,
            "alpha": 1.0,
            "opaque": True,
            "ignores_mouse": False,
            "key": True,
            "main": True,
            "frame": "{{540, 354}, {720, 500}}",
        })
    if control.get("normal"):
        windows.append({
            "window": NORMAL,
            "class": "NSWindow",
            "visible": True,
            "onscreen": True,
            "occlusion": True,
            "level": 0,
            "intended_level": 0,
            "alpha": 1.0,
            "opaque": True,
            "ignores_mouse": False,
            "key": False,
            "main": False,
            "frame": "{{40, 40}, {800, 560}}",
        })
    return {
        "active": True,
        "other_front": bool(control.get("other_front")),
        "key_window": SETTINGS if control.get("settings") else 0,
        "main_window": SETTINGS if control.get("settings") else 0,
        "first_responder": "-",
        "hidden": False,
        "routing_enabled": True,
        "activation_grant": False,
        "monitors": 0,
        "windows": windows,
        "cursor": "{900, 1168}",
        "buttons": 0,
    }


def peer_pid():
    path = base() / "peer.pid"
    try:
        pid = int(path.read_text().strip())
    except (OSError, ValueError):
        return 0
    try:
        os.kill(pid, 0)
    except OSError:
        return 0
    return pid


def route_for(run, control, x, y):
    inside = bool(control.get("expanded")) and inside_expanded(x, y)
    if os.environ.get("FAKE_MISMATCH_AT") == f"{x},{y}":
        return {"pid": APP_PID, "wid": PANEL, "layer": 3,
                "model": {"target": 0, "ws_pid": APP_PID, "why": "test-mismatch"}}
    pid = peer_pid()
    if pid and control.get("settings"):
        return {"pid": pid, "wid": PANEL, "layer": 0,
                "model": {"target": 0, "ws_pid": pid, "why": "equal_level_behind"}}
    if inside:
        return {"pid": APP_PID, "wid": PANEL, "layer": 3,
                "model": {"target": PANEL, "ws_pid": APP_PID, "why": "local"}}
    return {"pid": FINDER_PID, "wid": 0, "layer": 0,
            "model": {"target": 0, "ws_pid": FINDER_PID}}


def bump_oracle(run, control):
    control["oracle_ok"] = control.get("oracle_ok", 0) + 1
    write_control(run, control)


def log_call(*parts):
    path = os.environ.get("FAKE_LOG")
    if not path:
        return
    with open(path, "a") as handle:
        handle.write(" ".join(str(part) for part in parts) + "\n")


def real_input(run):
    with open(Path(run) / "vp.jsonl", "a") as handle:
        handle.write('{"event":"global_monitor_dropped_untagged","x":1}\n')


def handle(command, rest, run, batch=False):
    control = read_control(run) if run is not None else {}
    if command == "state":
        result = state_for(run, control)
        write_control(run, control)
        return {"ok": True, "result": result}, 0
    if command == "stats":
        return {"ok": True, "result": {
            "oracle_ok": control.get("oracle_ok", 0),
            "oracle_bad": control.get("oracle_bad", 0),
            "dropped": 0,
        }}, 0
    if command == "route":
        x, y = int(float(rest[0])), int(float(rest[1]))
        log_call("ROUTE", x, y)
        control = read_control(run)
        bump_oracle(run, control)
        control = read_control(run)
        return route_for(run, control, x, y), 0
    if command == "move":
        x, y = int(float(rest[0])), int(float(rest[1]))
        log_call("MOVE", x, y, rest[2] if len(rest) > 2 else 4,
                 f"{time.monotonic():.6f}")
        control = read_control(run)
        control["moves"] = control.get("moves", 0) + 1
        control["cursor"] = (x, y)
        control["expanded"] = inside_expanded(x, y)
        write_control(run, control)
        if control["expanded"]:
            log = Path(run) / "data" / "Logs" / "Glance.log"
            with log.open("a") as handle:
                handle.write(f"2026-12-08T00:00:00Z INFO t={control['moves']} "
                             "code=hover.decision source=monitor decision=expanded "
                             "reason=expanded\n")
        after = os.environ.get("FAKE_REAL_INPUT_AFTER_MOVES")
        if after is not None and control["moves"] == int(after):
            real_input(run)
        return {"ok": True, "action": "move", "point": [x, y],
                "real_cursor_moved": False, "front": "Finder(501)"}, 0
    if command == "click":
        # The peer tie opens Settings through the expanded panel's gear at (1146, 26).
        if len(rest) >= 2 and int(float(rest[0])) == 1146 and int(float(rest[1])) == 26:
            control["settings"] = True
            write_control(run, control)
        return {"ok": True, "action": "click", "point": rest[:2],
                "real_cursor_moved": False, "front": "Finder(501)"}, 0
    if command == "menu":
        control["settings"] = True
        write_control(run, control)
        return {"ok": True, "result": {"verb": "menu-action", "ok": True}}, 0
    if command == "key":
        control["settings"] = False
        write_control(run, control)
        return {"ok": True, "action": "key", "keycode": int(rest[0]),
                "flags": 0, "front": "Finder(501)"}, 0
    if command == "cmd":
        words = " ".join(rest).split()
        verb = words[0] if words else ""
        if verb == "tags":
            wid = int(words[1])
            tags0 = 1024 if control.get("expanded") else 0
            return {"ok": True, "result": {"id": 0, "verb": "tags",
                                           "result": {"window": wid, "tags0": tags0,
                                                      "tags1": 0}, "ok": True}}, 0
        if verb == "pixel":
            wid = int(words[1])
            x, y = int(words[2]), int(words[3])
            hit = bool(control.get("expanded")) and inside_expanded(x, y)
            return {"ok": True, "result": {"id": 0, "verb": "pixel",
                                           "result": {"window": wid, "alpha_hit": hit},
                                           "ok": True}}, 0
        if verb == "normal-window":
            control["normal"] = True
            write_control(run, control)
            return {"ok": True, "result": {"id": 0, "verb": "normal-window",
                                           "result": {"window": NORMAL}, "ok": True}}, 0
        return {"ok": False, "error": "unknown_command"}, 1
    if command == "focus":
        pid = control.get("front_pid", FINDER_PID)
        return {"ok": True, "front": f"Finder({pid})", "front_pid": pid,
                "front_bundle": "com.apple.finder", "keyboard": "Finder",
                "hid_idle_seconds": 1000.0}, 0
    if command == "stack":
        return {"screen": SCREEN, "levels": {"minimum": -2147483648, "desktop": -2147483648},
                "windows": []}, 0
    if command == "peer-list":
        pid = peer_pid()
        return {"ok": True, "pids": [pid] if pid else []}, 0
    if command == "peer-activate":
        pid = peer_pid()
        if pid:
            control["front_pid"] = pid
            control["other_front"] = True
            write_control(run, control)
        return {"ok": bool(pid), "pid": pid}, 0
    if command == "peer-stop":
        path = base() / "peer.pid"
        try:
            path.unlink()
        except OSError:
            pass
        return {"ok": True, "pids": []}, 0
    if command == "preflight":
        return {"ok": True, "result": {"ok": True}}, 0
    if command == "stop":
        try:
            (base() / "current").unlink()
        except OSError:
            pass
        return {"ok": True, "stopped": APP_PID, "run_dir": str(run)}, 0
    return {"ok": False, "error": f"unknown command: {command}"}, 1


def start(rest):
    app = ""
    ident = "run"
    for index, argument in enumerate(rest):
        if argument == "--app" and index + 1 < len(rest):
            app = rest[index + 1]
        if argument == "--id" and index + 1 < len(rest):
            ident = rest[index + 1]
    base().mkdir(parents=True, exist_ok=True)
    run = base() / "runs" / f"{ident}-{os.getpid()}"
    (run / "home").mkdir(parents=True, exist_ok=True)
    (run / "data").mkdir(parents=True, exist_ok=True)
    (run / "qa").mkdir(parents=True, exist_ok=True)
    session = {
        "pid": APP_PID, "app": app, "bin": app + "/Contents/MacOS/Glance",
        "bundleID": "com.heyimteee.glance.dev", "runDir": str(run),
        "home": str(run / "home"), "dataDir": str(run / "data"),
        "qaDir": str(run / "qa"), "logPath": str(run / "vp.jsonl"),
        "fifoPath": str(run / "vp.cmd"), "hidden": "--visible" not in rest,
        "startedAt": "2026-12-08T00:00:00Z", "startStamp": "test",
        "id": ident,
    }
    (run / "session.json").write_text(json.dumps(session))
    (run / "vp.jsonl").write_text("")
    log = (
        "overlay-input source=regions window=42 kind=0 event=CGPoint { x: 0.0, y: 0.0 } "
        "cursor=CGPoint { x: 900.0, y: 1161.0 } local=(340.0, 8.0) "
        "frame=CGRect { origin: CGPoint { x: 560.0, y: 949.0 }, "
        "size: CGSize { width: 680.0, height: 220.0 } } "
        "input=Regions buttons=0 captured=false ignore=false "
        "regions=[[20.0, 0.0, 660.0, 190.0]]\n"
        "GLANCE_WAKE_TRACE enter=100.000 first_frame=100.100 content=100.200 settled=100.500\n")
    env_values = [rest[i + 1] for i, item in enumerate(rest)
                  if item == "--env" and i + 1 < len(rest)]
    if "GLANCE_PACING_PROBE=1" in env_values:
        log += "PACING_PROBE_SUMMARY warm_p50_interval_ms=8.50 frames=64\n"
    (run / "app.log").write_text(log)
    logs = run / "data" / "Logs"
    logs.mkdir(parents=True, exist_ok=True)
    (logs / "Glance.log").write_text(
        "2026-12-08T00:00:00Z INFO t=1 code=hover.decision "
        "source=monitor decision=expanded reason=expanded\n")
    write_control(run, {"expanded": False, "settings": False, "normal": False,
                        "front_pid": FINDER_PID, "other_front": False,
                        "oracle_ok": 0, "oracle_bad": 0, "moves": 0})
    (base() / "current").write_text(str(run))
    return {"ok": True, "session": session, "preflight": {"ok": True}}, 0


def run_batch(args):
    run = session_dir(args)
    if not (Path(run) / "session.json").exists():
        print(json.dumps({"ok": False, "error": "no session"}))
        return 1
    die_after = os.environ.get("FAKE_BATCH_DIE_AFTER")
    count = 0
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        words = line.split()
        command, rest = words[0], words[1:]
        if command == "batch":
            answer = {"ok": False, "error": "nested batch"}
        else:
            answer, _ = handle(command, rest, run, batch=True)
        print(json.dumps(answer, sort_keys=True))
        sys.stdout.flush()
        count += 1
        if die_after is not None and count >= int(die_after):
            return 1
        if command == "stop":
            return 0
    return 0


def main():
    args = sys.argv[1:]
    log_call("PROC", os.getpid(), args[0] if args else "none")
    run = None
    if args and args[0] != "batch":
        try:
            run = session_dir(args)
        except Exception:
            run = None
    if args and args[0] == "batch":
        return run_batch(args[1:])
    if not args:
        print(json.dumps({"ok": False, "error": "usage"}))
        return 1
    command, rest = args[0], args[1:]
    if command == "start":
        answer, code = start(rest)
        print(json.dumps(answer, sort_keys=True))
        return code
    if command in ("focus", "stack", "peer-list"):
        answer, code = handle(command, rest, None)
        print(json.dumps(answer, sort_keys=True))
        return code
    if run is None or not (Path(run) / "session.json").exists():
        print(json.dumps({"ok": False, "error": "no current session"}))
        return 1
    answer, code = handle(command, rest, run)
    print(json.dumps(answer, sort_keys=True))
    return code


if __name__ == "__main__":
    sys.exit(main())
