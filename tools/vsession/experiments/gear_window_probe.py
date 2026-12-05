#!/usr/bin/env python3
"""REG-157 cold-first-hover probe (hidden mode only; test builds only).

Usage:
  gear_window_probe.py launch    # 10 trials: first hover immediately after launch
  gear_window_probe.py sweep     # first-hover start delay sweep
  gear_window_probe.py capture   # captures at 100/500/1000/3000 ms after immediate hover

Uses vsessionctl; never touches the real cursor/display. The app is stopped on exit.
"""
import json, os, re, subprocess, sys, time

V = os.path.expanduser("~/dev/glance-v13/t85/tools/vsession/build/vsessionctl")
APP = os.path.expanduser("~/dev/glance-v13/t84/dist/Glance.app")
CAPTURE_WINDOW = None


def run(*args):
    return subprocess.run([V] + list(args), capture_output=True, text=True)


def current():
    return open(os.path.expanduser("~/Library/Caches/glance-vsession/current")).read().strip()


def state():
    return json.loads(run("state").stdout).get("result", {})


def regions(root):
    path = root + "/app.log"
    if not os.path.exists(path):
        return None
    for line in reversed(open(path, errors="ignore").read().splitlines()):
        if "source=regions" in line:
            match = re.search(r"regions=(\[\[[^]]*\]\])", line)
            return match.group(1) if match else None
    return None


def start(tag, config=None):
    args = ["start", "--app", APP, "--id", tag, "--env", "RUNE_OVERLAY_TRACE_INPUT=1"]
    if config:
        args += ["--config", config]
    run(*args)
    return current()


def hover():
    run("move", "900", "600", "1")
    run("move", "900", "8", "20")


def stop():
    run("stop")


def launch_trials():
    windows = []
    for trial in range(10):
        root = start(f"reg157-launch-{trial}")
        run("move", "900", "600", "1")
        t0 = time.monotonic()
        hover()
        frame_t = region_t = None
        last = None
        while time.monotonic() - t0 < 3.2:
            info = state()
            panel = [w for w in info.get("windows", [])
                     if w.get("class") == "RuneOverlayPanel" and w.get("visible")]
            if frame_t is None and panel and "680, 220" in panel[0]["frame"]:
                frame_t = time.monotonic() - t0
            last = regions(root) or last
            if region_t is None and last and "[[20.0" in last:
                region_t = time.monotonic() - t0
            if frame_t is not None and region_t is not None:
                break
            time.sleep(0.02)
        window = ((region_t - frame_t) * 1000 if frame_t is not None and region_t is not None
                  else (3200 if frame_t is not None else None))
        windows.append(window)
        print(trial, "frame_ms", None if frame_t is None else round(frame_t * 1000),
              "regions_ms", None if region_t is None else round(region_t * 1000),
              "window_ms", window, "regions", last)
        stop()
    print("launch windows_ms", windows)


def sweep():
    for delay in [0, 0.5, 1, 1.5, 2, 2.5, 3, 3.5, 4, 5]:
        root = start(f"reg157-sweep-{delay}")
        time.sleep(delay)
        hover()
        time.sleep(0.15)
        print(delay, regions(root))
        stop()


def captures():
    root = start("reg157-capture")
    run("move", "900", "600", "1")
    t0 = time.monotonic()
    hover()
    for ms in [100, 500, 1000, 3000]:
        time.sleep(max(0, t0 + ms / 1000 - time.monotonic()))
        directory = f"{root}/reg157-capture-{ms}"
        run("cmd", f"capture all {directory}")
        print(ms, directory)
    print("route", run("route", "1146", "26").stdout.strip())
    stop()


if __name__ == "__main__":
    commands = {"launch": launch_trials, "sweep": sweep, "capture": captures}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        raise SystemExit(__doc__)
    try:
        commands[sys.argv[1]]()
    finally:
        stop()
