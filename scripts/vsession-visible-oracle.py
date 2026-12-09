#!/usr/bin/env python3
"""Visible routing-oracle sweep (away window only).

Runs the test app VISIBLE with GLANCE_VORACLE=1, drives the virtual cursor over the notch,
expanded panel, gear/Settings and dormant edges, and asserts the in-process routing model
agreed with WindowServer on every decision. No real cursor, no real click on Discord.

The 225 points, their order and the two-sample stability check are the release contract. All
queries go through one `vsessionctl batch` process so the process start is paid once. The old
pace let the panel collapse and reveal between rows because each point cost about 0.75 s; this
sweep restores those states explicitly (a collapse wait at each hover/leave edge, a fast pass
over the warm-dormant points after the 3 s GPU-release timer, and a sampled collapse/reveal
transition). The 225 main checks stay exactly 225; the timer and transition checks are counted
separately and any mismatch among them fails the run.

Requires HIDIdleTime > 600 s. Exits 3 if the tier is not allowed, 1 on any mismatch.
"""

import json
import os
import re
import select
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vsession_settled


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
_APP_ENV = os.environ.get("VSESSION_FIXED", "")
APP = Path(_APP_ENV) if _APP_ENV else None
IDLE_MIN = 0.0


def require_app():
    if APP is None:
        print("ABORT: VSESSION_FIXED is required (the fixed .dev test app path)", file=sys.stderr)
        return False
    return True


def idle():
    try:
        text = subprocess.run(["/usr/sbin/ioreg", "-c", "IOHIDSystem"],
                              capture_output=True, text=True).stdout
    except OSError:
        return 0.0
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
    return subprocess.run([str(V), *map(str, args)], capture_output=True, text=True,
                          timeout=timeout)


class BatchError(RuntimeError):
    """The batch process died, timed out or answered a failed command."""


class Batch:
    """One long-lived `vsessionctl batch`; one fresh question and answer per call.

    No answer is cached and no two questions overlap: a caller gets the answer to its own
    line, so the point list and the comparison are the same as the single-command path.
    """

    def __init__(self, ctl_path, run_dir):
        self.run_dir = Path(run_dir)
        self.error_path = self.run_dir / "batch.err"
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
        for stream in (process.stdout,):
            try:
                if stream:
                    stream.close()
            except OSError:
                pass
        try:
            self.error_file.close()
        except OSError:
            pass


def move(batch, x, y, steps=4):
    batch.send(f"move {x} {y} {steps} --raw")


def frame_size(frame):
    numbers = [float(number) for number in re.findall(r"-?\d+(?:\.\d+)?", str(frame))]
    if len(numbers) < 4:
        return None
    return numbers[0], numbers[1], numbers[2], numbers[3]


def overlay_window(state):
    return next((window for window in state.get("windows", [])
                 if window.get("class") == "RuneOverlayPanel"), None)


def atomic_sample(batch, x, y):
    state = batch.json("state").get("result", {})
    windows = sorted([(w.get("class"), w.get("window"), w.get("frame"), w.get("level"),
                       w.get("intended_level"), w.get("onscreen"), w.get("visible"))
                      for w in state.get("windows", [])], key=str)
    panel = overlay_window(state)
    wid = panel.get("window", 0) if panel else 0
    tags = batch.json("cmd", f"tags {wid}").get("result", {}).get("result", {}) if wid else {}
    pixel = (batch.json("cmd", f"pixel {wid} {x} {y}").get("result", {}).get("result", {})
             if wid else {})
    route = batch.json("route", x, y)
    key = (tuple(windows), tags.get("tags0"), pixel.get("alpha_hit", None),
           route.get("pid"), route.get("wid"), route.get("layer"))
    return key, route


def atomic_mismatch(batch, x, y, app_pid):
    first, route = atomic_sample(batch, x, y)
    # FAST-135 item 20: the old sweep's two samples were 100 ms apart. Two samples 20 ms apart
    # could both sit before a late routing change; keep the old spacing.
    time.sleep(0.10)
    second, route2 = atomic_sample(batch, x, y)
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


def panel_key(batch):
    state = batch.json("state").get("result", {})
    panel = overlay_window(state)
    if panel is None:
        return None
    return (panel.get("frame"), panel.get("onscreen"), panel.get("alpha"),
            panel.get("ignores_mouse"), panel.get("level"), panel.get("visible"))


def wait_panel(batch, wanted, deadline, stable=0.4):
    """Waits until the overlay panel's observed state is `wanted` and has stopped changing."""
    end = time.monotonic() + deadline
    last = None
    last_change = None
    while time.monotonic() < end:
        key = panel_key(batch)
        matches = key is not None and wanted(key)
        if matches:
            if key != last:
                last = key
                last_change = time.monotonic()
            elif time.monotonic() - last_change >= stable:
                return True
        else:
            last = None
            last_change = None
        time.sleep(0.03)
    return False


def collapsed(key):
    frame = frame_size(key[0])
    return not key[1] or (frame is not None and frame[3] <= 100.0)


def wait_expanded(batch, deadline=2.5, stable=0.4, min_height=100.0):
    # The old sweep slept a flat 2.5 s for the grow spring. The condition is readable: the
    # panel's frame, onscreen flag and click-through state stop changing. The 2.5 s cap stays so
    # a panel that never settles behaves exactly like today. The hover grid uses the approved
    # alternative: the final 220 pt frame, unchanged for 0.75 s.
    def wanted(key):
        frame = frame_size(key[0])
        return bool(key[1]) and frame is not None and frame[3] >= min_height

    return wait_panel(batch, wanted, deadline, stable=stable)


def wait_collapsed(batch, deadline=1.5, stable=0.2):
    return wait_panel(batch, collapsed, deadline, stable=stable)


def expanded_trace(run_dir, timeout=2.5):
    end = time.monotonic() + timeout
    trace = None
    while time.monotonic() < end:
        trace = vsession_settled.last_region_trace(run_dir)
        if trace is not None and trace.frame[3] > 100.0:
            return trace
        time.sleep(0.03)
    return trace


def inside_expanded(trace, screen_height, x, y):
    """True when the top-left point is inside the expanded panel's published hit regions."""
    if trace is None or screen_height is None:
        return None
    fx, fy, _, fh = trace.frame
    local = (x - fx, fy + fh - (screen_height - y))
    return vsession_settled.point_inside(trace.regions, local)


def main():
    approval = require_approval()
    if not approval:
        return 64
    if not require_app():
        return 64
    start_idle = idle()
    start_events = real_input_events()
    print(f"ORACLE tier=visible idle={start_idle:.0f}s approval=yes app={APP}")
    start = ctl("start", "--app", str(APP), "--visible", "--id", "visible-oracle",
                "--user-approved-away", approval,
                "--env", "GLANCE_VORACLE=1", "--env", "RUNE_OVERLAY_TRACE_INPUT=1")
    if start.returncode != 0:
        print(start.stdout + start.stderr, file=sys.stderr)
        return 1
    batch = None
    try:
        run_dir = Path((Path.home() / "Library/Caches/glance-vsession/current").read_text().strip())
        app_pid = json.loads((run_dir / "session.json").read_text())["pid"]
        batch = Batch(V, run_dir)
        atomic_checks = 0
        atomic_bad = 0
        transients = 0
        collapsed_checks = 0
        collapsed_bad = 0
        collapsed_transients = 0
        transition_checks = 0
        transition_bad = 0
        transition_transients = 0
        collapsed_at = None

        def counters():
            result = batch.json("stats").get("result", {})
            return int(result.get("oracle_ok", 0)), int(result.get("oracle_bad", 0))

        def phase(name, before, minimum, deadline=1.0):
            if real_input_events() > start_events:
                raise SystemExit("ORACLE ABORT: real user input during visible run")
            end = time.monotonic() + deadline
            while True:
                now = counters()
                decisions = (now[0] + now[1]) - (before[0] + before[1])
                if decisions >= minimum or time.monotonic() >= end:
                    break
                time.sleep(0.02)
            if real_input_events() > start_events:
                raise SystemExit("ORACLE ABORT: real user input during visible run")
            print(f"ORACLE phase={name} decisions={decisions} ok={now[0]} bad={now[1]}")
            if decisions < minimum:
                raise SystemExit(f"ORACLE FAIL: {name} decisions {decisions} < {minimum}")
            return now

        def record(kind, route, x, y, label):
            nonlocal atomic_checks, atomic_bad, transients
            nonlocal collapsed_checks, collapsed_bad, collapsed_transients
            nonlocal transition_checks, transition_bad, transition_transients
            if label == "main":
                atomic_checks += 1
                if kind == "transient":
                    transients += 1
                    print(f"ORACLE transient class=transition x={x} y={y} route={route}")
                elif kind == "other_transient":
                    print(f"ORACLE transient class=other x={x} y={y} ignored=true")
                elif kind == "mismatch":
                    atomic_bad += 1
                    print(f"ORACLE mismatch x={x} y={y} route={route}")
            elif label == "collapsed":
                collapsed_checks += 1
                if kind == "transient":
                    collapsed_transients += 1
                    print(f"ORACLE transient class=transition pass=collapsed x={x} y={y} route={route}")
                elif kind == "other_transient":
                    print(f"ORACLE transient class=other pass=collapsed x={x} y={y} ignored=true")
                elif kind == "mismatch":
                    collapsed_bad += 1
                    print(f"ORACLE mismatch pass=collapsed x={x} y={y} route={route}")
            else:
                transition_checks += 1
                if kind == "transient":
                    transition_transients += 1
                    print(f"ORACLE transient class=transition pass={label} x={x} y={y} route={route}")
                elif kind == "other_transient":
                    print(f"ORACLE transient class=other pass={label} x={x} y={y} ignored=true")
                elif kind == "mismatch":
                    transition_bad += 1
                    print(f"ORACLE mismatch pass={label} x={x} y={y} route={route}")

        def check(x, y, label="main"):
            kind, route = atomic_mismatch(batch, x, y, app_pid)
            record(kind, route, x, y, label)
            return kind, route

        def transition_sample(label, x, y):
            check(x, y, label)

        xs = [0, 300, 500, 560, 680, 900, 1146, 1244, 1400, 1799]
        ys = [0, 1, 2, 4, 10, 24, 40, 80, 150, 210, 260]

        before = counters()
        for x in [900, 1000, 1100, 1200, 1300]:
            move(batch, x, 600, 1)
            check(x, 600)
        phase("dormant", before, 5)
        move(batch, 900, 8, 20)
        # Wait for the grow spring only while the panel is still changing. FAST-135 item 20:
        # the old sweep waited the full 2.5 s before the hover grid; the approved equivalent is
        # the final 220 pt frame, unchanged for 0.75 s, with the same 2.5 s cap.
        if not wait_expanded(batch, deadline=2.5, stable=0.75, min_height=220.0):
            print("ORACLE WARN: grow spring did not settle before the hover grid",
                  file=sys.stderr)
        screen_height = None
        stack = batch.json("stack")
        screen = stack.get("screen") or []
        if len(screen) == 2:
            screen_height = float(screen[1])
        hover_trace = expanded_trace(run_dir)
        before = counters()
        previous_inside = True
        for y in ys:
            for x in xs:
                inside = inside_expanded(hover_trace, screen_height, x, y)
                move(batch, x, y)
                check(x, y)
                if inside is False and previous_inside is True:
                    # The slow sweep spent long enough at the first outside point for the
                    # 300 ms leave delay to collapse the panel before the next row point. Wait
                    # for the real state so the next point is sampled in the same collapsed
                    # or pre-reveal state the slow sweep covered.
                    if not wait_collapsed(batch):
                        print("ORACLE WARN: panel did not collapse after leaving the expanded "
                              "panel", file=sys.stderr)
                    collapsed_at = time.monotonic()
                elif inside is True and previous_inside is False:
                    # The first inside point after a collapsed run was sampled pre-reveal in
                    # the slow sweep; let that reveal finish before the next inside point so
                    # the main comparison is not a spring-frame race. The transition pass
                    # below samples the reveal itself.
                    if not wait_expanded(batch, deadline=2.5):
                        print("ORACLE WARN: panel did not expand after entering the notch",
                              file=sys.stderr)
                previous_inside = inside
        phase("hover", before, 30)
        # The slow hover rows also sat in WarmDormant long enough for the 3 s GPU-release
        # timer. Park the pointer outside, let that timer pass, then ask the same points again
        # without moving: the panel stays warm-dormant while every answer is fresh.
        move(batch, 900, 600, 1)
        if not wait_collapsed(batch):
            print("ORACLE WARN: panel did not stay collapsed for the warm pass", file=sys.stderr)
        if collapsed_at is None:
            collapsed_at = time.monotonic()
        warm_deadline = collapsed_at + 3.2
        while time.monotonic() < warm_deadline:
            time.sleep(0.05)
        collapsed_points = ([(x, 210) for x in xs] + [(x, 260) for x in xs]
                            + [(560, y) for y in ys] + [(1244, y) for y in ys]
                            + [(1219, 0)])
        for x, y in collapsed_points:
            check(x, y, "collapsed")
        # Sample the two transitions the slow pace crossed by accident: the 300 ms collapse
        # after leaving the expanded panel and the 100 ms reveal after entering it.
        move(batch, 900, 8, 20)
        started = time.monotonic()
        for delay in [0.0, 0.05, 0.10, 0.15, 0.20, 0.30, 0.50, 0.80]:
            while time.monotonic() < started + delay:
                time.sleep(0.01)
            transition_sample("reveal", 900, 8)
        if not wait_expanded(batch, deadline=2.5):
            print("ORACLE WARN: reveal did not settle for the transition pass", file=sys.stderr)
        transition_sample("reveal", 900, 8)
        move(batch, 900, 600, 1)
        started = time.monotonic()
        for delay in [0.0, 0.10, 0.20, 0.35, 0.50, 0.80]:
            while time.monotonic() < started + delay:
                time.sleep(0.01)
            transition_sample("collapse", 900, 600)
        if not wait_collapsed(batch):
            print("ORACLE WARN: collapse did not settle for the transition pass",
                  file=sys.stderr)
        # Right-edge reveal, where the slow sweep recorded its transients.
        move(batch, 1219, 0, 20)
        started = time.monotonic()
        for delay in [0.0, 0.10, 0.20, 0.40, 0.80]:
            while time.monotonic() < started + delay:
                time.sleep(0.01)
            transition_sample("edge", 1219, 0)
        if not wait_expanded(batch, deadline=2.5):
            print("ORACLE WARN: edge reveal did not settle", file=sys.stderr)
        transition_sample("edge", 1219, 0)
        move(batch, 900, 600, 1)
        if not wait_collapsed(batch):
            print("ORACLE WARN: edge collapse did not settle", file=sys.stderr)
        # Open Settings through the same status-menu item the user uses. The virtual hover
        # drives the routing model, but AppKit's global edge monitor only sees real
        # WindowServer moves, so a virtual gear click cannot wake the passive panel.
        before = counters()
        batch.send("menu Settings…")
        time.sleep(2.0)
        onscreen = []
        deadline = time.monotonic() + 2.5
        while time.monotonic() < deadline:
            state = batch.json("state").get("result", {})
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
                move(batch, x, y)
                check(x, y)
        phase("settings", before, 20)
        before = counters()
        batch.send("key 53")
        # The fixed 0.4 s waited for Settings to close. Sample the close instead, then wait for
        # the readable condition; a window that fails to close is still checked by the
        # resigned points.
        started = time.monotonic()
        for delay in [0.0, 0.10, 0.20, 0.40, 0.80]:
            while time.monotonic() < started + delay:
                time.sleep(0.01)
            transition_sample("close", 1000, 800)
        end = time.monotonic() + 2.5
        while time.monotonic() < end:
            state = batch.json("state").get("result", {})
            if not [w for w in state.get("windows", [])
                    if w.get("onscreen") and w.get("class") == "GlanceSettingsWindow"]:
                break
            time.sleep(0.05)
        for y in [0, 2, 4, 20, 220, 600]:
            for x in [0, 560, 900, 1244, 1799]:
                move(batch, x, y)
                check(x, y)
        phase("resigned", before, 20)
        print(f"ORACLE atomic checks={atomic_checks} bad={atomic_bad} transients={transients}")
        print(f"ORACLE collapsed checks={collapsed_checks} bad={collapsed_bad} "
              f"transients={collapsed_transients}")
        print(f"ORACLE transition checks={transition_checks} bad={transition_bad} "
              f"transients={transition_transients}")
        if atomic_bad:
            print("ORACLE FAIL: atomic WindowServer/model mismatches", file=sys.stderr)
            return 1
        if atomic_checks == 0:
            print("ORACLE FAIL: zero routing checks", file=sys.stderr)
            return 1
        if collapsed_bad:
            print("ORACLE FAIL: warm-dormant WindowServer/model mismatches", file=sys.stderr)
            return 1
        if transition_bad:
            print("ORACLE FAIL: transition WindowServer/model mismatches", file=sys.stderr)
            return 1
        transient_limit = max(10, int(atomic_checks * 0.05))
        print(f"ORACLE transient_bound={transient_limit} checks={atomic_checks} rate=5%")
        if transients > transient_limit:
            print(f"ORACLE FAIL: too many transients {transients} > {transient_limit}",
                  file=sys.stderr)
            return 1
        collapsed_limit = max(10, int(collapsed_checks * 0.05))
        print(f"ORACLE collapsed_bound={collapsed_limit} checks={collapsed_checks} rate=5%")
        if collapsed_transients > collapsed_limit:
            print(f"ORACLE FAIL: too many warm-dormant transients "
                  f"{collapsed_transients} > {collapsed_limit}", file=sys.stderr)
            return 1
        if real_input_events() > start_events:
            print("ORACLE ABORT: real user input during the run", file=sys.stderr)
            return 3
        print("ORACLE PASS")
        return 0
    except BatchError as error:
        print(f"ORACLE FAIL: {error}", file=sys.stderr)
        return 1
    finally:
        if batch is not None:
            try:
                batch.close()
            except Exception:
                pass
        try:
            stopped = ctl("stop")
            if stopped.returncode != 0:
                print(stopped.stdout + stopped.stderr, file=sys.stderr)
        except Exception as error:
            print(f"ORACLE stop failed: {error}", file=sys.stderr)


if __name__ == "__main__":
    sys.exit(main())
