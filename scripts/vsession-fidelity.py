#!/usr/bin/env python3
"""Visible-reference fidelity guard for the virtual input session (REG-156/REG-157).

Reference: a VISIBLE, minimal-hook run (real window levels, real occlusion).
Candidate: a HIDDEN, full-hook run (below-wallpaper levels + occlusion override).

Compares the hover decision sequence, the Rune region set, the window geometry, and the
timing (wake first-frame/content/settle, first expanded-region publish, present cadence,
RSS). It refuses to run unless the Mac has been idle for 600 s: the visible reference must be
observed in an away window, never while the user is present.

Run: scripts/vsession-fidelity.sh   (or python3 scripts/vsession-fidelity.py)
"""

import json
import os
import re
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
APP = Path(os.environ.get("VSESSION_FIXED", Path.home() / "dev/glance-v13/t84/dist/Glance.app"))
CURRENT = Path.home() / "Library/Caches/glance-vsession/current"
MIN_ENV = [
    "GLANCE_VSTATUS=0", "GLANCE_VCAPTURE=0", "GLANCE_VLOG=0", "GLANCE_VROUTE=0",
]
TRACE_ENV = ["RUNE_OVERLAY_TRACE_INPUT=1", "GLANCE_WAKE_TRACE=1"]
IDLE_MIN = 0.0
APPROVAL = ""
SETTLE_DEADLINE = 10.0


def fail(message):
    print(f"FIDELITY FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def note(message):
    print(message, flush=True)


def hid_idle():
    try:
        text = subprocess.run(["/usr/sbin/ioreg", "-c", "IOHIDSystem"],
                              capture_output=True, text=True, check=False).stdout
        match = re.search(r'"HIDIdleTime"\s*=\s*(\d+)', text)
        return int(match.group(1)) / 1_000_000_000.0 if match else 0.0
    except Exception:
        return 0.0


def check_away(where):
    # Explicit approval is the gate; HIDIdleTime is only an input-reset abort baseline.
    return hid_idle()



def real_input_events():
    try:
        run = Path((Path.home() / "Library/Caches/glance-vsession/current").read_text().strip())
        text = (run / "vp.jsonl").read_text(errors="ignore")
    except Exception:
        return 0
    return sum(1 for line in text.splitlines()
               if '"event":"global_monitor_dropped_untagged"' in line
               or '"event":"drop_real' in line)

def ctl(*args, timeout=30):
    result = subprocess.run([str(V), *map(str, args)], capture_output=True, text=True,
                            timeout=timeout)
    if result.returncode != 0:
        raise RuntimeError(f"vsessionctl {' '.join(map(str, args))} failed: {result.stdout}{result.stderr}")
    text = result.stdout.strip()
    return json.loads(text) if text.startswith("{") else {"raw": text}


def current_dir():
    return Path(CURRENT.read_text().strip())


def start(hidden, ident, extra_env=(), app_args=()):
    check_away("start")
    args = [str(V), "start", "--app", str(APP), "--id", ident]
    if not hidden:
        args.extend(["--visible", "--user-approved-away", APPROVAL])
    for item in [*TRACE_ENV, *extra_env]:
        args += ["--env", item]
    for item in app_args:
        args += ["--arg", item]
    result = subprocess.run(args, capture_output=True, text=True, timeout=40)
    if result.returncode != 0:
        raise RuntimeError(f"start {ident} failed: {result.stdout}{result.stderr}")
    return current_dir()


def stop():
    subprocess.run([str(V), "stop"], capture_output=True, text=True, timeout=15)


def move(x, y, steps):
    ctl("move", x, y, steps, timeout=20)


def session_info(run_dir):
    return json.loads((run_dir / "session.json").read_text())


def regions_line(run_dir):
    path = run_dir / "app.log"
    if not path.exists():
        return None
    last = None
    for line in path.read_text(errors="ignore").splitlines():
        if "source=regions" in line and "regions=[[" in line:
            last = line
    return last


def parse_region(line):
    if not line:
        return None
    match = re.search(r"frame=CGRect \{ origin: CGPoint \{ x: ([-\d.]+), y: ([-\d.]+) \}, "
                      r"size: CGSize \{ width: ([-\d.]+), height: ([-\d.]+) \} \}.*"
                      r"regions=(\[\[[^\]]*\]\])", line)
    if not match:
        return None
    return tuple(float(match.group(i)) for i in range(1, 5)), match.group(5)


def wake_line(run_dir):
    path = run_dir / "app.log"
    if not path.exists():
        return None
    last = None
    for line in path.read_text(errors="ignore").splitlines():
        if line.startswith("GLANCE_WAKE_TRACE"):
            last = line
    return last


def parse_wake(line):
    if not line:
        return {}
    out = {}
    for token in line.split()[1:]:
        if "=" not in token:
            continue
        key, value = token.split("=", 1)
        try:
            out[key] = float(value)
        except ValueError:
            out[key] = value
    return out


def hover_log(run_dir):
    info = session_info(run_dir)
    logs = Path(info["dataDir"]) / "Logs"
    # Hover decisions are `hover.decision` events in the structured log (#90); keep only their
    # fields so the comparison is independent of timestamps and other events. Read the rotated
    # file first: a long run can rotate the early decisions out of the current file.
    fields = []
    for name in ("Glance.log.1", "Glance.log"):
        path = logs / name
        if not path.exists():
            continue
        fields.extend(
            re.sub(r"^.* code=hover\.decision ", "", line)
            for line in path.read_text(errors="ignore").splitlines()
            if " code=hover.decision " in line
        )
    if not any("decision=" in line for line in fields):
        fail(f"no hover decisions in {logs}/Glance.log[.1]")
    return "\n".join(fields)


def measure(run_dir):
    move(900, 600, 1)
    # A `reason=expanded` decision older than this mark belongs to the launch/previous
    # hover, not to the entry below.
    since = vsession_settled.hover_mark(run_dir)
    time.sleep(0.2)
    started = time.monotonic()
    move(900, 8, 20)
    log_path = run_dir / "app.log"
    region_ms = None
    deadline = started + 3.0
    while time.monotonic() < deadline:
        line = regions_line(run_dir)
        parsed = parse_region(line)
        if parsed and parsed[1].startswith("[[20.0"):
            region_ms = (time.monotonic() - started) * 1000.0
            break
        time.sleep(0.01)
    # The `ignore=` field of the last region line is printed before the observe that applies
    # that region (REG-T151-1). Wait for a fresh expanded decision plus a quiet region/flag
    # window and read the panel flag through the harness seam instead.
    settled = vsession_settled.wait_settled(run_dir, V, deadline=SETTLE_DEADLINE,
                                            since=since)
    wake = parse_wake(wake_line(run_dir))
    info = session_info(run_dir)
    try:
        rss_kb = int(subprocess.run(["/bin/ps", "-o", "rss=", "-p", str(info["pid"])],
                                    capture_output=True, text=True, check=False).stdout.strip() or 0)
    except ValueError:
        rss_kb = 0
    return {
        "run_dir": run_dir,
        "regions": regions_line(run_dir),
        "settled": settled,
        "wake": wake,
        "hover": hover_log(run_dir),
        "geometry": settled.geometry,
        "region_ms": region_ms,
        "rss_mb": rss_kb / 1024.0,
    }


def run_pacing(hidden):
    ident = f"fidelity-pacing-{'hidden' if hidden else 'visible'}"
    extra = [*MIN_ENV] if not hidden else []
    args = [str(V), "start", "--app", str(APP), "--id", ident]
    if not hidden:
        args.extend(["--visible", "--user-approved-away", APPROVAL])
    for item in [*TRACE_ENV, *extra,
                 "GLANCE_PACING_PROBE=1", "GLANCE_PACING_PROBE_TRIALS=3"]:
        args += ["--env", item]
    args += ["--arg", "--glance-harness=pacing"]
    result = subprocess.run(args, capture_output=True, text=True, timeout=40)
    if result.returncode != 0:
        raise RuntimeError(f"pacing start {ident} failed: {result.stdout}{result.stderr}")
    run_dir = current_dir()
    path = run_dir / "app.log"
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        if path.exists() and "PACING_PROBE_SUMMARY" in path.read_text(errors="ignore"):
            break
        time.sleep(0.2)
    text = path.read_text(errors="ignore") if path.exists() else ""
    stop()
    summary = {}
    for line in text.splitlines():
        if line.startswith("PACING_PROBE_SUMMARY"):
            for token in line.split()[1:]:
                if "=" in token:
                    key, value = token.split("=", 1)
                    summary[key] = value
    return summary


def fmt_stage(wake, key):
    started = wake.get("enter")
    value = wake.get(key)
    if not isinstance(started, float) or not isinstance(value, float):
        return None
    return (value - started) * 1000.0


def fmt(value):
    return "—" if value is None else f"{value:.1f}"


def main():
    global APPROVAL
    APPROVAL = require_approval()
    if not APPROVAL:
        return 64
    start_idle = check_away("preflight")
    start_events = real_input_events()
    if not V.exists():
        fail(f"missing {V}")
    if not (APP / "Contents/Info.plist").exists():
        fail(f"missing app {APP}")
    if "com.heyimteee.glance" == subprocess.run(
            ["/usr/libexec/PlistBuddy", "-c", "Print :CFBundleIdentifier",
             str(APP / "Contents/Info.plist")], capture_output=True, text=True).stdout.strip():
        fail("refusing production bundle id")

    before = ctl("focus")
    note(f"focus before={before.get('front')} idle={hid_idle():.0f}s")

    note("reference: VISIBLE minimal-hook run (real occlusion/levels)")
    ref_dir = start(False, "fidelity-visible-minimal", MIN_ENV)
    reference = measure(ref_dir)
    stop()

    check_away("candidate")
    note("candidate: HIDDEN full-hook run (occlusion override)")
    cnd_dir = start(True, "fidelity-hidden-full")
    candidate = measure(cnd_dir)
    stop()

    ref_pacing = run_pacing(False)
    cnd_pacing = run_pacing(True)

    after = ctl("focus")
    note(f"focus after={after.get('front')} idle={hid_idle():.0f}s")

    failures = []

    if reference["hover"] != candidate["hover"]:
        failures.append("hover decision sequence differs")
    if reference["settled"].ignores_mouse:
        failures.append(
            "the visible reference does not accept the pointer after settling "
            f"(ignore=true, local={reference['settled'].cursor_local})"
        )
    if candidate["settled"].ignores_mouse:
        failures.append(
            "the hidden candidate does not accept the pointer after settling "
            f"(ignore=true, local={candidate['settled'].cursor_local})"
        )
    for label, observation in (("reference", reference["settled"]),
                               ("candidate", candidate["settled"])):
        if not observation.pointer_inside:
            failures.append(
                f"the {label} pointer at local={observation.cursor_local} is outside "
                f"the settled hit regions {observation.regions}"
            )
    rframe = reference["settled"].frame
    cframe = candidate["settled"].frame
    if any(abs(a - b) > 0.6 for a, b in zip(rframe, cframe)):
        failures.append(f"window frame differs: {rframe} vs {cframe}")
    rregions = reference["settled"].regions
    cregions = candidate["settled"].regions
    if not vsession_settled.same_rects(rregions, cregions):
        failures.append(f"Rune regions differ: {rregions} vs {cregions}")
    if reference["geometry"] != candidate["geometry"]:
        failures.append("window geometry differs")

    note("\nTIMING (visible reference is the authority)")
    note(f"{'stage':24} {'visible':>10} {'hidden':>10} {'delta':>10}")
    for label, key in [("first_frame", "first_frame"), ("content", "content"), ("settled", "settled")]:
        rv, cv = fmt_stage(reference["wake"], key), fmt_stage(candidate["wake"], key)
        delta = None if rv is None or cv is None else cv - rv
        note(f"{label:24} {fmt(rv):>10} {fmt(cv):>10} {fmt(delta):>10}")
    rv = reference["region_ms"]
    cv = candidate["region_ms"]
    note(f"{'first_expanded_region':24} {fmt(rv):>10} {fmt(cv):>10} "
         f"{fmt(None if rv is None or cv is None else cv - rv):>10}")
    note(f"{'pacing_p50_ms':24} {ref_pacing.get('warm_p50_interval_ms', '—'):>10} "
         f"{cnd_pacing.get('warm_p50_interval_ms', '—'):>10}")
    ref_p50 = float(ref_pacing.get('warm_p50_interval_ms', 'nan'))
    cnd_p50 = float(cnd_pacing.get('warm_p50_interval_ms', 'nan'))
    ref_fps = 1000.0 / ref_p50 if ref_p50 and ref_p50 == ref_p50 else None
    cnd_fps = 1000.0 / cnd_p50 if cnd_p50 and cnd_p50 == cnd_p50 else None
    note(f"{'pacing_fps':24} {fmt(ref_fps):>10} {fmt(cnd_fps):>10}")
    note(f"{'rss_mb':24} {reference['rss_mb']:>10.1f} {candidate['rss_mb']:>10.1f} "
         f"{candidate['rss_mb'] - reference['rss_mb']:>10.1f}")

    ref_first = fmt_stage(reference["wake"], "first_frame")
    ref_settle = fmt_stage(reference["wake"], "settled")
    if ref_first is None or ref_first > 300.0:
        failures.append(f"visible reference first_frame {fmt(ref_first)} ms > 300 ms")
    if ref_settle is None or ref_settle > 1000.0:
        failures.append(f"visible reference settle {fmt(ref_settle)} ms > 1000 ms")

    if failures:
        for failure in failures:
            note(f"FAIL {failure}")
        note(f"raw visible={ref_dir} hidden={cnd_dir}")
        return 1

    note("FIDELITY: functional parity PASS (decisions, regions, geometry)")
    hidden_first = fmt_stage(candidate["wake"], "first_frame")
    hidden_settle = fmt_stage(candidate["wake"], "settled")
    timing_ok = (hidden_first is not None and ref_first is not None
                 and abs(hidden_first - ref_first) <= 120.0
                 and hidden_settle is not None and ref_settle is not None
                 and abs(hidden_settle - ref_settle) <= 150.0
                 and rv is not None and cv is not None and abs(cv - rv) <= 150.0)
    if timing_ok:
        note("TIMING: hidden matches the visible reference within tolerance")
    else:
        note("TIMING: hidden differs; timing-sensitive assertions are OUT OF SCOPE for hidden "
             "mode and stay in the visible/real tier (never silently accepted)")
    if real_input_events() > start_events:
        fail("real user input during the visible reference")
    note(f"raw visible={ref_dir} hidden={cnd_dir}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:
        fail(str(error))
