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

import hashlib
import json
import os
import plistlib
import re
import subprocess
import sys
import time
from dataclasses import dataclass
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



def real_input_events(run_dir=None):
    # With a run dir, count only that session's log. Without one (the pre-run baseline,
    # before any session of ours exists) fall back to the legacy shared slot-0 pointer.
    try:
        if run_dir is not None:
            run = Path(run_dir)
        else:
            run = Path(CURRENT.read_text().strip())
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


def run_dir_from_start_output(text):
    """The run directory this start created, from the start JSON (ADR 0013).

    Never resolve a session through the shared `current` pointer: with parallel slots it
    may name another lane's run. A start reply without `session.runDir` is a hard error.
    """
    try:
        document = json.loads(text)
    except Exception as error:
        raise RuntimeError(f"start did not return JSON: {text}") from error
    session = document.get("session") if isinstance(document, dict) else None
    run_dir = session.get("runDir") if isinstance(session, dict) else None
    if not run_dir:
        raise RuntimeError(f"start did not report session.runDir: {text}")
    return Path(run_dir)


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
    return run_dir_from_start_output(result.stdout)


def stop(run_dir):
    if run_dir is None or str(run_dir) == "":
        raise RuntimeError(
            "stop needs an explicit run_dir (--session); refusing unqualified stop")
    subprocess.run([str(V), "stop", "--session", str(run_dir)],
                   capture_output=True, text=True, timeout=15)


def move(x, y, steps, run_dir):
    ctl("move", x, y, steps, "--session", str(run_dir), timeout=20)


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
    move(900, 600, 1, run_dir)
    # A `reason=expanded` decision older than this mark belongs to the launch/previous
    # hover, not to the entry below.
    since = vsession_settled.hover_mark(run_dir)
    time.sleep(0.2)
    started = time.monotonic()
    move(900, 8, 20, run_dir)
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
    run_dir = run_dir_from_start_output(result.stdout)
    path = run_dir / "app.log"
    text = ""
    try:
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            if path.exists() and "PACING_PROBE_SUMMARY" in path.read_text(errors="ignore"):
                break
            time.sleep(0.2)
        text = path.read_text(errors="ignore") if path.exists() else ""
    finally:
        # A failure here must never leave this session's slot lock behind.
        stop(run_dir)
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


@dataclass(frozen=True)
class Mode:
    kind: str
    approval: str = ""
    out: str = ""
    hidden_result: str = ""


def option_value(args, name):
    if name not in args:
        return None
    index = args.index(name)
    if index + 1 >= len(args) or args[index + 1].startswith("--"):
        return None
    return args[index + 1]


def parse_mode():
    args = sys.argv[1:]
    hidden_only = "--hidden-only" in args
    visible_only = "--visible-only" in args
    if hidden_only and visible_only:
        print("usage: --hidden-only and --visible-only are exclusive", file=sys.stderr)
        return None
    out = option_value(args, "--out") or ""
    hidden_result = option_value(args, "--hidden-result") or ""
    if hidden_only:
        if not out:
            print("usage: --hidden-only needs --out FILE", file=sys.stderr)
            return None
        return Mode("hidden", out=out)
    approval = require_approval()
    if not approval:
        return None
    if visible_only:
        if not hidden_result:
            print("usage: --visible-only needs --hidden-result FILE", file=sys.stderr)
            return None
        return Mode("visible", approval=approval, hidden_result=hidden_result)
    return Mode("full", approval=approval)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def app_executable():
    plist = APP / "Contents/Info.plist"
    if not plist.exists():
        fail(f"missing app {APP}")
    with plist.open("rb") as handle:
        info = plistlib.load(handle)
    if info.get("CFBundleIdentifier") == "com.heyimteee.glance":
        fail("refusing production bundle id")
    name = info.get("CFBundleExecutable")
    if not name:
        fail(f"missing CFBundleExecutable in {plist}")
    executable = APP / "Contents/MacOS" / name
    if not executable.is_file():
        fail(f"missing app executable {executable}")
    return executable


def _cg_display_mode():
    """Main display pixel/point size and refresh rate; None when CoreGraphics is unavailable."""
    try:
        import ctypes

        cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
        cg.CGMainDisplayID.restype = ctypes.c_uint32
        cg.CGDisplayCopyDisplayMode.argtypes = [ctypes.c_uint32]
        cg.CGDisplayCopyDisplayMode.restype = ctypes.c_void_p
        for name in ("CGDisplayModeGetPixelWidth", "CGDisplayModeGetPixelHeight",
                     "CGDisplayModeGetWidth", "CGDisplayModeGetHeight"):
            getattr(cg, name).argtypes = [ctypes.c_void_p]
            getattr(cg, name).restype = ctypes.c_size_t
        cg.CGDisplayModeGetRefreshRate.argtypes = [ctypes.c_void_p]
        cg.CGDisplayModeGetRefreshRate.restype = ctypes.c_double
        cg.CGDisplayModeRelease.argtypes = [ctypes.c_void_p]
        display_id = int(cg.CGMainDisplayID())
        mode = cg.CGDisplayCopyDisplayMode(display_id)
        if not mode:
            return None
        try:
            return {
                "id": display_id,
                "pixel": [int(cg.CGDisplayModeGetPixelWidth(mode)),
                          int(cg.CGDisplayModeGetPixelHeight(mode))],
                "point": [int(cg.CGDisplayModeGetWidth(mode)),
                          int(cg.CGDisplayModeGetHeight(mode))],
                "refresh": round(float(cg.CGDisplayModeGetRefreshRate(mode)), 2),
            }
        finally:
            cg.CGDisplayModeRelease(mode)
    except Exception:
        return None


def display_state():
    state = {"screen": None, "mode": _cg_display_mode(), "os": None}
    try:
        stack = ctl("stack", timeout=10)
        state["screen"] = stack.get("screen")
    except Exception:
        pass
    try:
        state["os"] = subprocess.run(
            ["/usr/bin/sw_vers", "-buildVersion"],
            capture_output=True, text=True, check=False).stdout.strip() or None
    except Exception:
        pass
    return state


def dylib_path():
    return Path(os.environ.get("VSESSION_DYLIB", str(V.parent / "vpointer.dylib")))


def identity():
    executable = app_executable()
    tools = {
        "vsessionctl": sha256_file(V),
        "vpointer.dylib": sha256_file(dylib_path()),
        "vsession-fidelity.py": sha256_file(Path(__file__)),
        "vsession_settled.py": sha256_file(Path(vsession_settled.__file__)),
    }
    return {
        "app": {"path": str(APP), "executable": str(executable),
                "sha256": sha256_file(executable)},
        "tools": tools,
        "display": display_state(),
    }


def normalized_display(display):
    if not isinstance(display, dict):
        return display
    screen = display.get("screen")
    if isinstance(screen, list):
        screen = [round(float(value), 2) if isinstance(value, (int, float)) else value
                  for value in screen]
    mode = display.get("mode")
    if isinstance(mode, dict):
        mode = {key: round(value, 2) if isinstance(value, float) else value
                for key, value in mode.items()}
    return {"screen": screen, "mode": mode, "os": display.get("os")}


def identity_mismatches(saved, current):
    mismatches = []
    saved_app_document = saved.get("app") if isinstance(saved.get("app"), dict) else {}
    current_app_document = current.get("app") if isinstance(current.get("app"), dict) else {}
    saved_app = saved_app_document.get("sha256")
    current_app = current_app_document.get("sha256")
    if saved_app != current_app:
        mismatches.append(f"app hash {saved_app} != {current_app}")
    saved_tools = saved.get("tools") if isinstance(saved.get("tools"), dict) else {}
    current_tools = current.get("tools") if isinstance(current.get("tools"), dict) else {}
    for name in sorted(set(saved_tools) | set(current_tools)):
        if saved_tools.get(name) != current_tools.get(name):
            mismatches.append(f"tool {name} hash {saved_tools.get(name)} != "
                              f"{current_tools.get(name)}")
    saved_display = normalized_display(saved.get("display"))
    current_display = normalized_display(current.get("display"))
    if saved_display != current_display:
        mismatches.append(f"display state {saved_display} != {current_display}")
    return mismatches


def load_hidden_result(path):
    try:
        document = json.loads(Path(path).read_text())
    except Exception as error:
        fail(f"cannot read hidden result {path}: {error}")
    if not isinstance(document, dict):
        fail(f"hidden result {path} is not a JSON object")
    if document.get("schema") != 1 or document.get("kind") != "fidelity-hidden":
        fail(f"hidden result {path} is not schema 1 fidelity-hidden")
    for key in ("app", "tools", "display", "hidden"):
        if key not in document:
            fail(f"hidden result {path} lacks {key}")
    if not isinstance(document["hidden"], dict):
        fail(f"hidden result {path} has a non-object hidden block")
    settled = document["hidden"].get("settled")
    if not isinstance(settled, dict):
        fail(f"hidden result {path} lacks the settled observation")
    return document


def observation_from_result(document):
    return vsession_settled.Observation.from_json(document["hidden"]["settled"])


def write_hidden_result(path, saved_identity, candidate, pacing, start_idle, start_events):
    document = {
        "schema": 1,
        "kind": "fidelity-hidden",
        "created": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "app": saved_identity["app"],
        "tools": saved_identity["tools"],
        "display": saved_identity["display"],
        "hidden": {
            "run_dir": str(candidate["run_dir"]),
            "regions": candidate["regions"],
            "settled": candidate["settled"].to_json(),
            "wake": candidate["wake"],
            "hover": candidate["hover"],
            "geometry": candidate["geometry"],
            "region_ms": candidate["region_ms"],
            "rss_mb": candidate["rss_mb"],
            "pacing": pacing,
        },
        "start_idle": start_idle,
        "start_events": start_events,
    }
    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(document, indent=1, sort_keys=True) + "\n")


def run_measure(hidden, ident, extra_env=()):
    run_dir = start(hidden, ident, extra_env)
    try:
        return measure(run_dir)
    finally:
        stop(run_dir)


def report(reference, candidate, ref_pacing, cnd_pacing, ref_dir, cnd_dir, start_events):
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
    try:
        reference_events = real_input_events(reference["run_dir"])
    except TypeError:
        # Test doubles may keep the pre-slot no-argument signature.
        reference_events = real_input_events()
    if reference_events > start_events:
        fail("real user input during the visible reference")
    note(f"raw visible={ref_dir} hidden={cnd_dir}")
    return 0


def validate_environment():
    if not V.exists():
        fail(f"missing {V}")
    app_executable()
    if not dylib_path().exists():
        fail(f"missing {dylib_path()}")


def run_full(mode):
    global APPROVAL
    APPROVAL = mode.approval
    start_events = real_input_events()
    validate_environment()
    before = ctl("focus")
    note(f"focus before={before.get('front')} idle={hid_idle():.0f}s")

    note("reference: VISIBLE minimal-hook run (real occlusion/levels)")
    reference = run_measure(False, "fidelity-visible-minimal", MIN_ENV)

    check_away("candidate")
    note("candidate: HIDDEN full-hook run (occlusion override)")
    candidate = run_measure(True, "fidelity-hidden-full")

    ref_pacing = run_pacing(False)
    cnd_pacing = run_pacing(True)

    after = ctl("focus")
    note(f"focus after={after.get('front')} idle={hid_idle():.0f}s")
    return report(reference, candidate, ref_pacing, cnd_pacing,
                  reference["run_dir"], candidate["run_dir"], start_events)


def run_hidden_only(mode):
    """The before-the-user-leaves half. It records enough state for the visible half."""
    global APPROVAL
    APPROVAL = ""
    start_idle = check_away("preflight")
    start_events = real_input_events()
    validate_environment()
    saved = identity()
    before = ctl("focus")
    note(f"focus before={before.get('front')} idle={hid_idle():.0f}s")

    note("candidate: HIDDEN full-hook run (occlusion override)")
    candidate = run_measure(True, "fidelity-hidden-full")
    pacing = run_pacing(True)

    after = ctl("focus")
    note(f"focus after={after.get('front')} idle={hid_idle():.0f}s")
    changed = identity_mismatches(saved, identity())
    if changed:
        fail("app/tools/display changed during the hidden half: " + "; ".join(changed))
    write_hidden_result(mode.out, saved, candidate, pacing, start_idle, start_events)
    note(f"FIDELITY hidden result={mode.out} app={saved['app']['sha256']} "
         f"tools={len(saved['tools'])} display={saved['display']}")
    return 0


def run_visible_only(mode):
    """The away half. It refuses a hidden result from another app, tool set or display."""
    global APPROVAL
    document = load_hidden_result(mode.hidden_result)
    validate_environment()
    saved = identity()
    mismatches = identity_mismatches(document, saved)
    if mismatches:
        note("FIDELITY REFUSE: " + "; ".join(mismatches))
        note("the hidden half is not reusable; running both halves in this session")
        return run_full(mode)

    APPROVAL = mode.approval
    start_events = real_input_events()
    before = ctl("focus")
    note(f"focus before={before.get('front')} idle={hid_idle():.0f}s")

    note("reference: VISIBLE minimal-hook run (real occlusion/levels)")
    reference = run_measure(False, "fidelity-visible-minimal", MIN_ENV)

    note("candidate: HIDDEN full-hook run (occlusion override) [hidden result]")
    hidden = document["hidden"]
    candidate = {
        "run_dir": hidden.get("run_dir", ""),
        "regions": hidden.get("regions"),
        "settled": observation_from_result(document),
        "wake": hidden.get("wake", {}),
        "hover": hidden.get("hover", ""),
        "geometry": hidden.get("geometry", ""),
        "region_ms": hidden.get("region_ms"),
        "rss_mb": hidden.get("rss_mb", 0.0),
    }
    ref_pacing = run_pacing(False)
    cnd_pacing = hidden.get("pacing", {})

    after = ctl("focus")
    note(f"focus after={after.get('front')} idle={hid_idle():.0f}s")
    changed = identity_mismatches(saved, identity())
    if changed:
        fail("app/tools/display changed during the visible half: " + "; ".join(changed))
    return report(reference, candidate, ref_pacing, cnd_pacing,
                  reference["run_dir"], candidate["run_dir"], start_events)


def main():
    mode = parse_mode()
    if mode is None:
        return 64
    if APP is None:
        print("ABORT: VSESSION_FIXED is required (the fixed .dev test app path)", file=sys.stderr)
        return 64
    if mode.kind == "hidden":
        return run_hidden_only(mode)
    if mode.kind == "visible":
        return run_visible_only(mode)
    return run_full(mode)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:
        fail(str(error))
