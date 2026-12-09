#!/usr/bin/env python3
"""Environment-bound one-time real-cursor calibration record for the virtual-session tooling.

The record is written only by the away bundle, only from evidence files produced in that run.
The key is the macOS build, hardware model, display profile, the SHA-256 of every compiled
pointer-path harness binary (`dylib`, `ctl`, `user_input`, `peer`, `real_gate`) and the harness
protocol version. The app build and the scenario binary are provenance only (#164): rebuilding
or editing the app, or changing `Scenarios.swift`/`vsession-scenario`, never invalidates the
record, and a pointer-tool source edit cannot invalidate it unless the compiled binary changes.
A change to the macOS build, hardware, display profile, protocol or any pointer-path tool above
does retire it. `write` hashes and parses every required file itself; there
are no default-pass flags. `check` re-hashes and re-parses the stored copies, and rejects a
stale environment, a changed tool binary, a changed protocol, failed result, missing evidence
or tampered file. It also stores the approved ceilings from `release.toml` (ADR 0006) and
their digest; a changed ceiling refuses the record with the changed key, so `--final`
cannot verify evidence measured against different limits. Memory is stored as one contract:
the visible `settings-visible.log` certifies, the hidden measurement (when present) stays
`deferred-to-visible` with its measured offset, and `check` prints which tier certified.

Schema 6 (FAST-135, user approval 2026-12-08): the away run keeps at least ten real-cursor
rounds by default. #164 makes fewer rounds an explicit switch only: `--real-cursor-rounds N`
with N >= 3 (never below 3) on `write` and on `check`; the default stays strictly 10, so a
3-round record is refused by a default `check` and verifies only with `--real-cursor-rounds 3`.
The old-build REG-154 confirmation and the duplicate hidden Settings gate leave the
record. `real-reg154.txt` and `settings-hidden/*` are accepted as extra evidence when the
fallback bundle still produces them, but they are not required. The hidden chain, the oracle
(real-current) and the visible Settings log remain required and are parsed here.
A legacy app-bound record is refused and must be re-recorded with
`scripts/vsession-away-bundle.sh --user-approved-away <token>`.
"""
import argparse
import hashlib
import json
import math
import os
import re
import shutil
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_ceilings  # noqa: E402
import vsession_memory_tier  # noqa: E402

# Bumped when the record shape changes (schema 5 records predate the FAST-135 evidence set).
SCHEMA = 6
# Bump when the snapshot/act/wait protocol or the record's interface changes.
PROTOCOL = 2
# Pointer-path tools only (#164). The scenario binary is deliberately absent: it is hashed
# into `provenance` at write time (when present) and never keys the record, so an app or
# Scenario change does not retire it while any change below does.
TOOL_BINARIES = {
    "dylib": "tools/vsession/build/vpointer.dylib",
    "ctl": "tools/vsession/build/vsessionctl",
    "user_input": "tools/vsession/user-input/build/user-input-detect",
    "peer": "tools/vsession/peer/dist/GlancePeer.app/Contents/MacOS/GlancePeer",
    "real_gate": "tools/vsession/build/real-input-gate",
}
SCENARIO_BINARY = "tools/vsession/build/vsession-scenario"
# Required by schema 6. The oracle (real-current), the visible Settings log and the hidden
# chain are what the record certifies. The hidden chain is produced before the user leaves.
EVIDENCE = (
    "real-current.txt",
    "settings-visible.log",
    "hidden-chain.json",
)
# FAST-135 removed the old-build REG-154 confirmation and the duplicate hidden Settings gate
# from the away run. The fallback bundle still produces these; accept and parse them when
# present, but never require them.
OPTIONAL_EVIDENCE = (
    "real-reg154.txt",
    "settings-hidden/gate.log",
    "settings-hidden/load.log",
    "settings-hidden/summary.json",
    "settings-compare.json",
)
# The default is strictly 10 (FAST-135); 3 is reachable only as the explicit switch (#164).
DEFAULT_REQUIRED_CURRENT_ROUNDS = 10
MIN_REQUIRED_CURRENT_ROUNDS = 3
REQUIRED_CURRENT_ROUNDS = DEFAULT_REQUIRED_CURRENT_ROUNDS
REQUIRED_CHECKS = (
    "gear_opens_settings",
    "menu_opens_settings",
    "tab_moves_focus",
    "esc_closes_settings",
    "sidebar_hover_changes",
)


class CalibrationError(Exception):
    """The environment or the record key cannot be established."""


def _command_output(argv):
    try:
        result = subprocess.run(argv, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return None
    if result.returncode != 0:
        return None
    return result.stdout.strip()


def macos_build() -> str:
    override = os.environ.get("GLANCE_MACOS_BUILD")
    if override:
        return override
    return _command_output(["/usr/bin/sw_vers", "-buildVersion"]) or "unknown"


def hardware_model() -> str:
    override = os.environ.get("GLANCE_HW_MODEL")
    if override:
        return override
    return _command_output(["/usr/sbin/sysctl", "-n", "hw.model"]) or "unknown"


def _resolution(text):
    match = re.search(r"(\d+)\s*x\s*(\d+)", text or "")
    if not match:
        return None, None
    return int(match.group(1)), int(match.group(2))


def detected_display():
    text = _command_output(["/usr/sbin/system_profiler", "-json", "SPDisplaysDataType"])
    if not text:
        raise CalibrationError("cannot read the display profile (system_profiler failed)")
    try:
        data = json.loads(text)
    except ValueError as error:
        raise CalibrationError(f"cannot read the display profile ({error})")
    screens = []
    for gpu in data.get("SPDisplaysDataType") or []:
        for device in gpu.get("spdisplays_ndrvs") or []:
            points = device.get("_spdisplays_resolution") or device.get(
                "spdisplays_resolution"
            ) or ""
            pixels = device.get("_spdisplays_pixels") or ""
            point_width, point_height = _resolution(points)
            pixel_width, pixel_height = _resolution(pixels)
            width = point_width or pixel_width
            height = point_height or pixel_height
            if width is None or height is None:
                continue
            scale = (
                round(pixel_width / point_width, 3)
                if point_width and pixel_width
                else 1.0
            )
            screens.append(
                {
                    "name": str(device.get("_name") or "display"),
                    "width": width,
                    "height": height,
                    "scale": scale,
                    "main": device.get("spdisplays_main") == "spdisplays_yes",
                }
            )
    if not screens:
        raise CalibrationError("cannot read the display profile (no displays)")
    return normalize_display({"screens": screens})


def normalize_display(data):
    if isinstance(data, str):
        try:
            data = json.loads(data)
        except ValueError as error:
            raise CalibrationError(f"invalid display profile ({error})")
    if not isinstance(data, dict):
        raise CalibrationError("invalid display profile (expected an object)")
    raw = data.get("screens")
    if not isinstance(raw, list) or not raw:
        raise CalibrationError("invalid display profile (screens must be a non-empty list)")
    screens = []
    for item in raw:
        if not isinstance(item, dict):
            raise CalibrationError("invalid display profile (screen must be an object)")
        try:
            screens.append(
                {
                    "name": str(item["name"]),
                    "width": int(item["width"]),
                    "height": int(item["height"]),
                    "scale": round(float(item.get("scale", 1.0)), 3),
                    "main": bool(item.get("main", False)),
                }
            )
        except (KeyError, TypeError, ValueError) as error:
            raise CalibrationError(f"invalid display profile ({error})")
    screens.sort(
        key=lambda screen: (
            screen["name"],
            screen["width"],
            screen["height"],
            screen["main"],
        )
    )
    return {"count": len(screens), "screens": screens}


def tool_hashes(root: Path):
    hashes = {}
    for role, relative in TOOL_BINARIES.items():
        path = root / relative
        if not path.is_file():
            raise CalibrationError(f"missing tool binary {relative}")
        hashes[role] = _sha256(path)
    return hashes


def scenario_sha256(root: Path):
    """Provenance only (#164): the scenario binary hash at write time, never a key field."""
    path = root / SCENARIO_BINARY
    return _sha256(path) if path.is_file() else None


def environment_key(root: Path, macos=None, hardware=None, display=None, protocol=None):
    return {
        "macos_build": macos or macos_build(),
        "hardware": {"model": hardware or hardware_model()},
        "display": normalize_display(display) if display is not None else detected_display(),
        "tools": tool_hashes(root),
        "protocol": PROTOCOL if protocol is None else int(protocol),
    }


def key_digest(key) -> str:
    payload = json.dumps(key, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(payload).hexdigest()


def record_path(root: Path, key) -> Path:
    return (
        root
        / "tools/vsession/calibration"
        / f"{key['macos_build']}-{key_digest(key)[:16]}.json"
    )


def _flatten(value, prefix=""):
    if isinstance(value, dict):
        for name in sorted(value):
            yield from _flatten(value[name], f"{prefix}{name}.")
    elif isinstance(value, list):
        yield prefix.rstrip("."), json.dumps(value, sort_keys=True)
    else:
        yield prefix.rstrip("."), value


def _short(value) -> str:
    text = str(value)
    return text if len(text) <= 18 else f"{text[:12]}..."


def key_differences(expected, actual):
    left = dict(_flatten(expected))
    right = dict(_flatten(actual))
    differences = []
    for name in sorted(set(left) | set(right)):
        if left.get(name) != right.get(name):
            differences.append(
                f"{name} {_short(left.get(name, 'missing'))} != "
                f"{_short(right.get(name, 'missing'))}"
            )
    return differences


def _key_ignoring_scenario(key):
    if not isinstance(key, dict):
        return None
    copied = json.loads(json.dumps(key))
    tools = copied.get("tools")
    if isinstance(tools, dict):
        tools.pop("scenario", None)
    return copied


def _same_key_ignoring_scenario(left, right) -> bool:
    """True when two keys agree on everything except a legacy `tools.scenario` entry."""
    ignored_left = _key_ignoring_scenario(left)
    return ignored_left is not None and ignored_left == _key_ignoring_scenario(right)


def _legacy_scenario_records(root, key):
    """Pre-#164 records whose key differs from the current key only by `tools.scenario`."""
    matches = []
    calibration = root / "tools/vsession/calibration"
    for candidate in sorted(calibration.glob("*.json")):
        try:
            record = json.loads(candidate.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if isinstance(record.get("key"), dict) and _same_key_ignoring_scenario(
            record["key"], key
        ):
            matches.append(candidate)
    return matches


def _read(path: Path) -> str:
    return path.read_text(encoding="utf-8", errors="ignore")


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def parse_real_current(text: str, required_rounds=REQUIRED_CURRENT_ROUNDS):
    match = re.search(
        r"REAL_SUMMARY runs=(\d+) keeps=(\d+) takes=(\d+) click=(\d+) row2=(\d+) row0=(\d+) "
        r".*? tab=(\d+) esc=(\d+) gear=(\d+) menu=(\d+)",
        text,
    )
    if not match:
        return {"passed": False, "reason": "missing REAL_SUMMARY"}
    runs, keeps, takes, click, row2, row0, tab, esc, gear, menu = map(int, match.groups())
    restored = re.search(
        r"REAL restored cursor=([-\d.]+),([-\d.]+) cursor_now=([-\d.]+),([-\d.]+) "
        r".*?user_windows_unchanged=(true|false).*?user_ok=(true|false)",
        text,
    )
    cursor_ok = bool(
        restored
        and max(
            abs(float(restored.group(1)) - float(restored.group(3))),
            abs(float(restored.group(2)) - float(restored.group(4))),
        )
        <= 1.5
    )
    windows_ok = bool(restored and restored.group(5) == "true" and restored.group(6) == "true")
    passed = (
        required_rounds >= MIN_REQUIRED_CURRENT_ROUNDS
        and runs >= required_rounds
        and all(
            count == runs
            for count in (keeps, takes, click, row2, row0, tab, esc, gear, menu)
        )
        and cursor_ok
        and windows_ok
    )
    return {
        "passed": passed,
        "required_runs": required_rounds,
        "runs": runs,
        "keeps": keeps,
        "takes": takes,
        "click": click,
        "row2": row2,
        "row0": row0,
        "tab": tab,
        "esc": esc,
        "gear": gear,
        "menu": menu,
        "cursor_restored": cursor_ok,
        "user_windows_unchanged": windows_ok,
    }


def parse_real_reg154(text: str):
    # REG-154 is a confirmation step: the real-HID cold click is observed, not expected red.
    match = re.search(
        r"REAL_SUMMARY runs=(\d+).*? click=(\d+).*? switch=(\d+)", text
    )
    if not match:
        return {"passed": False, "reason": "missing REG154 summary"}
    runs, click, switch = map(int, match.groups())
    app = re.search(
        r"REG154_APP path=(\S+) bundle=(\S+) sha256=([0-9a-f]+) commit=(\S+)", text
    )
    app_identity = (
        {"path": app.group(1), "bundle_id": app.group(2),
         "executable_sha256": app.group(3), "commit": app.group(4)}
        if app else {}
    )
    return {
        "passed": runs > 0,
        "runs": runs,
        "real_click_toggled": click,
        "switch_toggled": switch,
        "app": app_identity,
        "expectation": "confirmation: real-HID cold click observed",
    }


def parse_settings_gate(text: str, hidden=False, ceilings=None):
    failures = vsession_memory_tier.gate_failures(text)
    contract_failures, memory_failures = vsession_memory_tier.split_gate_failures(failures)
    open_match = re.search(r"^GATE open_ms=(\d+) first_frame_ms=(\d+)", text, re.M)
    memory = re.search(r"^GATE memory_open_mb=([\d.]+)", text, re.M)
    close = re.search(r"^GATE close10_mb=([\d.]+)", text, re.M)
    if hidden:
        # ADR 0006 section 5: hidden memory is deferred to the visible tier. The measurements
        # stay in `memory_failures` (never dropped); the hidden pass is about the non-memory
        # contract only, and memory_passed is absent rather than true.
        passed = "GATE PASS" in text or (
            "GATE done" in text and not contract_failures
        )
        return {
            "passed": passed,
            "memory_passed": None,
            "memory_tier": "deferred",
            "memory_failures": memory_failures,
            "failures": contract_failures,
            "open_ms": int(open_match.group(1)) if open_match else None,
            "first_frame_ms": int(open_match.group(2)) if open_match else None,
            "open_mb": float(memory.group(1)) if memory else None,
            "after_mb": float(close.group(1)) if close else None,
        }
    ceilings = ceilings or {}
    open_ceiling = ceilings.get("settings.memory.open_mb")
    closed_ceiling = ceilings.get("settings.memory.closed_mb")
    open_floor = ceilings.get("settings.memory.open_floor_mb")
    closed_floor = ceilings.get("settings.memory.closed_floor_mb")
    # Every range is required (ADR 0006, #176): a missing floor is refused by name, never
    # defaulted, because a floor invented in code would silently move the goal.
    missing_ranges = [
        name
        for name, value in (
            ("settings.memory.open_mb", open_ceiling),
            ("settings.memory.open_floor_mb", open_floor),
            ("settings.memory.closed_mb", closed_ceiling),
            ("settings.memory.closed_floor_mb", closed_floor),
        )
        if value is None
    ]
    if missing_ranges:
        raise CalibrationError(
            "the committed Settings memory ranges are missing: "
            + ", ".join(missing_ranges)
        )

    def number(pattern):
        match = re.search(pattern, text, re.M)
        if not match:
            return None
        try:
            value = float(match.group(1))
        except (TypeError, ValueError):
            return None
        if not math.isfinite(value) or value < 0:
            return None
        return value

    switches = {}
    for tab, visible, dropped in re.findall(
        r"^GATE switch tab=(\d+) .*? visible_ms=(\d+) dropped_frames=(\d+)", text, re.M
    ):
        switches[int(tab)] = {
            "visible_ms": float(visible),
            "dropped_frames": float(dropped),
        }
    preview = re.search(
        r"^GATE toggle .*? visible_ms=(\d+) .*? frame_gaps=(\d+)", text, re.M
    )
    idle = {}
    for pane, pct in re.findall(r"^GATE idle pane=(\d+) cpu_pct=([\d.]+)", text, re.M):
        try:
            value = float(pct)
        except ValueError:
            continue
        if math.isfinite(value) and value >= 0:
            idle[int(pane)] = value
    numbers = {
        "open_ms": number(r"^GATE open_ms=(\d+) first_frame_ms="),
        "first_frame_ms": number(r"^GATE open_ms=\d+ first_frame_ms=(\d+)"),
        "first_switch_ms": switches.get(1, {}).get("visible_ms"),
        "first_switch_dropped": switches.get(1, {}).get("dropped_frames"),
        "tab2_visible_ms": switches.get(2, {}).get("visible_ms"),
        "tab2_dropped": switches.get(2, {}).get("dropped_frames"),
        "tab0_visible_ms": switches.get(0, {}).get("visible_ms"),
        "tab0_dropped": switches.get(0, {}).get("dropped_frames"),
        "preview_ms": float(preview.group(1)) if preview else None,
        "preview_dropped": float(preview.group(2)) if preview else None,
        "idle_cpu_max": max(idle.values()) if idle else None,
        "memory_open_mb": number(r"^GATE memory_open_mb=([\d.]+)"),
        "close10_mb": number(r"^GATE close10_mb=([\d.]+)"),
    }
    done = bool(re.search(r"^GATE done$", text, re.M))
    level = re.search(r"^GATE level_open level=Some\((\d+)\) expected=(\d+)", text, re.M)
    shipped_level = bool(
        level and int(level.group(1)) == 0 and int(level.group(2)) == 0
    )
    idle_ok = set(idle) == {0, 1, 2}
    numbers_ok = done and idle_ok and all(
        value is not None for value in numbers.values()
    )
    # The range verdict needs a number: an empty or truncated log has nothing to classify, so
    # it never certifies memory. Both memory numbers and `GATE done` are required (#176 keeps
    # the floor report; item 19 keeps memory_passed from defaulting to true).
    open_verdict = (
        release_ceilings.classify(numbers["memory_open_mb"], open_floor, open_ceiling)
        if numbers["memory_open_mb"] is not None
        else None
    )
    after_verdict = (
        release_ceilings.classify(numbers["close10_mb"], closed_floor, closed_ceiling)
        if numbers["close10_mb"] is not None
        else None
    )
    memory_ok = (
        done
        and open_verdict is not None
        and after_verdict is not None
        and open_verdict != "over"
        and after_verdict != "over"
    )
    # The visible Settings gate is the memory and timing certifier. Every measurement failure
    # blocks except the known v1.3.4 target7 cycle residual, so a graphics failure cannot be
    # stored as a pass either.
    for failure in memory_failures:
        if not failure.startswith("target7 cycle="):
            memory_ok = False
    result = {
        # Start from not passed. Every field below needs evidence: GATE PASS, no contract
        # failure, GATE done, every certified number present and valid, memory within its
        # approved floor-maximum range.
        "passed": (
            "GATE PASS" in text
            and not failures
            and numbers_ok
            and memory_ok
            and shipped_level
        ),
        "gate_pass": "GATE PASS" in text,
        "shipped_level": shipped_level,
        "memory_passed": memory_ok,
        "memory_tier": "visible",
        "memory_failures": memory_failures,
        "failures": failures,
        "done": done,
        "numbers_ok": numbers_ok,
        "numbers": numbers,
        "open_ms": numbers["open_ms"],
        "first_frame_ms": numbers["first_frame_ms"],
        "open_mb": numbers["memory_open_mb"],
        "open_floor_mb": open_floor,
        "open_max_mb": open_ceiling,
        "open_verdict": open_verdict,
        "after_mb": numbers["close10_mb"],
        "after_floor_mb": closed_floor,
        "after_max_mb": closed_ceiling,
        "after_verdict": after_verdict,
    }
    return result


def parse_hidden_summary(path: Path):
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        return {"passed": False, "reason": f"unreadable summary: {error}"}
    return {
        "passed": bool(data.get("passed")) and not data.get("load_flagged"),
        "load_flagged": bool(data.get("load_flagged")),
        "structural": data.get("structural") or [],
        "failures": data.get("failures") or [],
    }


def parse_compare(path: Path):
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        return {"passed": False, "reason": f"unreadable compare: {error}"}
    return {
        "passed": bool(data.get("passed"))
        and not data.get("load_flagged")
        and not (data.get("failures") or []),
        "load_flagged": bool(data.get("load_flagged")),
        "failures": data.get("failures") or [],
        "rows": data.get("rows") or [],
        "visible": data.get("visible") or {},
        "hidden": data.get("hidden") or {},
    }


def parse_hidden_chain(path: Path):
    text = path.read_text(encoding="utf-8", errors="ignore")
    at = text.find("\n{\n")
    if at < 0:
        at = text.find("{")
    try:
        data = json.loads(text[at:]) if at >= 0 else {}
    except ValueError:
        data = {}
    checks = {}
    for scenario in data.get("scenarios", []):
        for check in scenario.get("checks", []):
            checks[check.get("id")] = bool(check.get("ok"))
    missing = [name for name in REQUIRED_CHECKS if checks.get(name) is not True]
    return {"passed": not missing, "missing": missing, "checks": checks}


def parse_load(path: Path):
    text = _read(path)
    match = re.search(r"^GATE_LOAD_SUMMARY (.+)$", text, re.M)
    if not match:
        return {"passed": False, "reason": "missing load summary"}
    values = {}
    for item in match.group(1).split():
        if "=" not in item:
            continue
        key, value = item.split("=", 1)
        if value in ("true", "false"):
            values[key] = value == "true"
        else:
            try:
                values[key] = float(value)
            except ValueError:
                values[key] = value
    samples = int(values.get("samples", 0))
    busy = int(values.get("busy_samples", 0))
    sustained = samples > 0 and busy / samples >= 0.5
    values["sustained_busy"] = sustained
    values["passed"] = samples > 0 and not sustained
    return values


def parse_ab(path: Path):
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        return {"passed": False, "reason": f"unreadable A/B evidence: {error}"}
    interleaved = [str(item) for item in data.get("interleaved") or []]
    passed = (
        data.get("method") == "relative-ab"
        and data.get("passed") is True
        and {"a", "b", "c"}.issubset(set(interleaved))
        and bool(data.get("ci"))
    )
    return {
        "passed": passed,
        "method": data.get("method"),
        "interleaved": interleaved,
        "ci": data.get("ci"),
        "winner": data.get("winner"),
    }


def evidence_files(run_dir: Path):
    """Required files that exist and optional files the fallback bundle still produced."""
    missing = [name for name in EVIDENCE if not (run_dir / name).is_file()]
    present = [name for name in EVIDENCE if (run_dir / name).is_file()]
    present.extend(
        name for name in OPTIONAL_EVIDENCE if (run_dir / name).is_file()
    )
    return present, missing


def collect_evidence(run_dir: Path, ceilings, required_rounds=REQUIRED_CURRENT_ROUNDS):
    required, missing = evidence_files(run_dir)
    if missing:
        return None, f"missing evidence files: {missing}"
    visible_text = _read(run_dir / "settings-visible.log")
    hidden_path = run_dir / "settings-hidden/gate.log"
    hidden_text = _read(hidden_path) if hidden_path.is_file() else ""
    results = {
        "real_current": parse_real_current(
            _read(run_dir / "real-current.txt"), required_rounds
        ),
        "settings_visible": parse_settings_gate(visible_text, ceilings=ceilings),
        # The hidden log is optional (FAST-135); when the fallback bundle produced it, keep its
        # measurements as deferred evidence. The visible log is always the certifier.
        "memory": vsession_memory_tier.describe_hidden_memory(hidden_text, visible_text),
        "hidden_chain": parse_hidden_chain(run_dir / "hidden-chain.json"),
    }
    if hidden_path.is_file():
        results["settings_hidden"] = parse_settings_gate(
            hidden_text, hidden=True, ceilings=ceilings
        )
    if (run_dir / "settings-hidden/summary.json").is_file():
        results["hidden_summary"] = parse_hidden_summary(
            run_dir / "settings-hidden/summary.json"
        )
    if (run_dir / "settings-compare.json").is_file():
        results["settings_compare"] = parse_compare(run_dir / "settings-compare.json")
    if (run_dir / "settings-hidden/load.log").is_file():
        results["hidden_load"] = parse_load(run_dir / "settings-hidden/load.log")
    if (run_dir / "real-reg154.txt").is_file():
        results["real_reg154"] = parse_real_reg154(_read(run_dir / "real-reg154.txt"))
    return results, None


def apply_ab(results, ab):
    if not (ab and ab.get("passed")):
        return results
    load = results.get("hidden_load") or {}
    if load.get("sustained_busy"):
        load["passed"] = True
        load["ab_certified"] = True
    hidden = results.get("settings_hidden") or {}
    timing_prefixes = ("target1 first_frame", "target2 ", "target3 ", "target5 ")
    if hidden.get("failures") and all(
        failure.startswith(timing_prefixes) for failure in hidden["failures"]
    ):
        hidden["passed"] = True
        hidden["ab_certified"] = True
    summary = results.get("hidden_summary") or {}
    if summary.get("load_flagged") and hidden.get("passed"):
        summary["passed"] = True
        summary["ab_certified"] = True
    return results


def evidence_failures(results):
    # real-reg154 and the hidden Settings gate are optional (FAST-135); when the fallback bundle
    # produced them they stay in the record as extra evidence but do not decide the record.
    required = ("real_current", "hidden_chain")
    failures = [name for name in required if not results.get(name, {}).get("passed")]
    visible = results.get("settings_visible") or {}
    if not visible.get("done"):
        failures.append("settings_visible_done")
    if not visible.get("numbers_ok"):
        failures.append("settings_visible_numbers")
    if not visible.get("memory_passed"):
        failures.append("settings_visible_memory")
    known_only = bool(visible.get("failures")) and all(
        failure.startswith("target5 pane=")
        or failure.startswith("target7 cycle=")
        or vsession_memory_tier.is_memory_failure(failure)
        for failure in visible.get("failures") or []
    )
    if not visible.get("gate_pass") and not known_only:
        failures.append("settings_visible_pass")
    if not visible.get("shipped_level"):
        failures.append("settings_visible_level")
    # The visible Settings gate is the certifier now that the away run no longer runs the
    # duplicate hidden gate. Any contract failure stops the record, except the two known
    # v1.3.4 exceptions (target5 pane and target7 cycle).
    blocking = [
        failure
        for failure in visible.get("failures") or []
        if not (
            failure.startswith("target5 pane=")
            or failure.startswith("target7 cycle=")
            or vsession_memory_tier.is_memory_failure(failure)
        )
    ]
    if blocking:
        failures.append("settings_visible_contract")
    return failures


def _add_key_arguments(parser):
    parser.add_argument("--root", default=None)
    parser.add_argument("--macos-build", default=None)
    parser.add_argument("--hw-model", default=None)
    parser.add_argument("--display-json", default=None)
    parser.add_argument("--protocol", type=int, default=None)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", default=str(Path(__file__).resolve().parent.parent))
    sub = parser.add_subparsers(dest="command", required=True)

    key_parser = sub.add_parser("key")
    _add_key_arguments(key_parser)

    check_parser = sub.add_parser("check")
    _add_key_arguments(check_parser)
    # The live app is reported beside the recorded provenance; it is never a key.
    check_parser.add_argument("--app-commit", default=None)
    check_parser.add_argument("--app-code-sha256", default=None)
    check_parser.add_argument("--require-live-app", action="store_true")
    check_parser.add_argument(
        "--real-cursor-rounds",
        type=int,
        default=DEFAULT_REQUIRED_CURRENT_ROUNDS,
        help="rounds this check requires (default strictly 10; 3 is the explicit switch)",
    )

    write_parser = sub.add_parser("write")
    _add_key_arguments(write_parser)
    write_parser.add_argument("--run-dir", default=None)
    write_parser.add_argument("--app-commit", required=True)
    write_parser.add_argument("--app-code-sha256", required=True)
    write_parser.add_argument("--ab-evidence", default=None)
    write_parser.add_argument(
        "--real-cursor-rounds",
        type=int,
        default=DEFAULT_REQUIRED_CURRENT_ROUNDS,
        help="rounds required of the evidence (default strictly 10; 3 is the explicit switch)",
    )

    args = parser.parse_args()
    required_rounds = getattr(args, "real_cursor_rounds", DEFAULT_REQUIRED_CURRENT_ROUNDS)
    if args.command in ("check", "write") and required_rounds < MIN_REQUIRED_CURRENT_ROUNDS:
        print(
            f"calibration required: --real-cursor-rounds needs at least "
            f"{MIN_REQUIRED_CURRENT_ROUNDS} (default {DEFAULT_REQUIRED_CURRENT_ROUNDS}); "
            f"got {required_rounds}",
            file=sys.stderr,
        )
        return 64
    root = Path(args.root or parser.get_default("root")).resolve()
    try:
        key = environment_key(
            root,
            args.macos_build,
            args.hw_model,
            args.display_json,
            args.protocol,
        )
    except CalibrationError as error:
        if args.command == "key":
            print(f"calibration key refused: {error}", file=sys.stderr)
            return 1
        print(f"calibration required: {error}", file=sys.stderr)
        print(
            "calibration required: re-record with "
            "scripts/vsession-away-bundle.sh --user-approved-away <token>",
            file=sys.stderr,
        )
        return 1
    if args.command == "key":
        print(json.dumps({"key": key, "key_id": key_digest(key)}, indent=2, sort_keys=True))
        return 0
    # A certification record is only meaningful for the approved limits. Read the one
    # committed file (ADR 0006) and bind the record to it; never fall back to a copy.
    try:
        ceilings = release_ceilings.load(root)
    except release_ceilings.CeilingsError as error:
        prefix = "calibration required" if args.command == "check" else "calibration write refused"
        print(f"{prefix}: {error}", file=sys.stderr)
        if args.command == "check":
            print(
                "calibration required: fix release.toml (ADR 0006) and re-record with "
                "scripts/vsession-away-bundle.sh --user-approved-away <token>",
                file=sys.stderr,
            )
        return 1
    if args.command == "check":
        return check(
            root,
            key,
            ceilings,
            args.app_commit,
            args.app_code_sha256,
            args.require_live_app,
            required_rounds,
        )
    if args.command == "write":
        return write(
            root,
            key,
            ceilings,
            args.run_dir,
            args.app_commit,
            args.app_code_sha256,
            args.ab_evidence,
            required_rounds,
        )
    return 2


def _missing_record(root, key, path):
    candidates = []
    legacy = []
    calibration = root / "tools/vsession/calibration"
    for candidate in sorted(calibration.glob("*.json")):
        try:
            record = json.loads(candidate.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if isinstance(record.get("key"), dict):
            candidates.append((record, candidate.name))
        elif record.get("macos_build") == key["macos_build"]:
            legacy.append(candidate.name)
    if candidates:
        record, name = candidates[0]
        if record.get("schema") != SCHEMA:
            print(
                f"calibration required: record {name} schema {record.get('schema')!r} "
                f"predates the current record shape (need {SCHEMA})",
                file=sys.stderr,
            )
        else:
            # A legacy record's `tools.scenario` entry is not a difference (#164):
            # only macOS, hardware, display, protocol and pointer-path tools retire it.
            differences = key_differences(
                _key_ignoring_scenario(key), _key_ignoring_scenario(record["key"])
            )
            detail = "; ".join(differences[:4]) or "record key mismatch"
            print(f"calibration required: key changed: {detail}", file=sys.stderr)
    elif legacy:
        print(
            f"calibration required: record {legacy[0]} is app-bound and predates the "
            f"environment-bound key",
            file=sys.stderr,
        )
    else:
        print(f"calibration required: no record {path.relative_to(root)}", file=sys.stderr)
    print(
        "calibration required: re-record with "
        "scripts/vsession-away-bundle.sh --user-approved-away <token>",
        file=sys.stderr,
    )
    return 1


def check(
    root,
    key,
    ceilings,
    live_commit=None,
    live_code=None,
    require_live=False,
    required_rounds=DEFAULT_REQUIRED_CURRENT_ROUNDS,
):
    path = record_path(root, key)
    if not path.is_file():
        # A pre-#164 record keyed with the scenario binary is the same record: every
        # other key field (macOS, hardware, display, protocol, pointer tools) must
        # still match exactly, so only the scenario entry may differ.
        legacy = _legacy_scenario_records(root, key)
        if len(legacy) == 1:
            path = legacy[0]
        elif len(legacy) > 1:
            print(
                "calibration required: ambiguous legacy calibration records match "
                "this environment; re-record with "
                "scripts/vsession-away-bundle.sh --user-approved-away <token>",
                file=sys.stderr,
            )
            return 1
        else:
            return _missing_record(root, key, path)
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        print(f"calibration required: unreadable record ({error})", file=sys.stderr)
        return 1
    if record.get("schema") != SCHEMA:
        print(
            f"calibration required: record schema mismatch (found "
            f"{record.get('schema')!r}, need {SCHEMA}); re-record with "
            f"scripts/vsession-away-bundle.sh --user-approved-away <token>",
            file=sys.stderr,
        )
        return 1
    if record.get("key") != key and not _same_key_ignoring_scenario(
        record.get("key"), key
    ):
        differences = key_differences(key, record.get("key") or {})
        detail = "; ".join(differences[:4]) or "record key mismatch"
        print(f"calibration required: key changed: {detail}", file=sys.stderr)
        return 1
    # The rounds the record was written under must agree with its own evidence and
    # never be below the floor; a legacy record without the field was written under
    # the old strictly-10 rule (its evidence `required_runs` says so too).
    stored_real = {}
    for entry in record.get("evidence") or []:
        if entry.get("name") == "real-current.txt":
            stored_real = entry.get("results") or {}
    stored_required_top = record.get("required_real_cursor_rounds")
    stored_required_evidence = stored_real.get("required_runs")
    if (
        stored_required_top is not None
        and stored_required_evidence is not None
        and stored_required_top != stored_required_evidence
    ):
        print(
            "calibration required: record required_real_cursor_rounds does not match "
            "its real-cursor evidence",
            file=sys.stderr,
        )
        return 1
    stored_required = (
        stored_required_top
        if stored_required_top is not None
        else stored_required_evidence
        if stored_required_evidence is not None
        else DEFAULT_REQUIRED_CURRENT_ROUNDS
    )
    if (
        isinstance(stored_required, bool)
        or not isinstance(stored_required, int)
        or stored_required < MIN_REQUIRED_CURRENT_ROUNDS
    ):
        print(
            "calibration required: record required_real_cursor_rounds is invalid",
            file=sys.stderr,
        )
        return 1
    if record.get("key_id") != key_digest(record["key"]):
        print("calibration required: record key digest mismatch", file=sys.stderr)
        return 1
    stored_ceilings = record.get("ceilings")
    stored_digest = record.get("ceilings_sha256")
    if not isinstance(stored_ceilings, dict) or not stored_digest:
        print(
            "calibration required: record has no committed ceilings; re-record with "
            "scripts/vsession-away-bundle.sh --user-approved-away <token>",
            file=sys.stderr,
        )
        return 1
    if release_ceilings.digest(stored_ceilings) != stored_digest:
        print("calibration required: record ceilings digest mismatch", file=sys.stderr)
        return 1
    if stored_digest != release_ceilings.digest(ceilings):
        changed = sorted(
            name
            for name in set(stored_ceilings) | set(ceilings)
            if stored_ceilings.get(name) != ceilings.get(name)
        )
        detail = ", ".join(changed[:6]) or "unknown"
        print(f"calibration required: ceilings changed: {detail}", file=sys.stderr)
        print(
            "calibration required: re-record with "
            "scripts/vsession-away-bundle.sh --user-approved-away <token>",
            file=sys.stderr,
        )
        return 1
    provenance = record.get("provenance") or {}
    if not provenance.get("app_commit") or not provenance.get("app_code_sha256"):
        print("calibration required: record has no app provenance", file=sys.stderr)
        return 1
    if require_live:
        if not live_commit or not live_code:
            print(
                "calibration required: --require-live-app needs --app-commit and "
                "--app-code-sha256",
                file=sys.stderr,
            )
            return 1
        if (
            provenance.get("app_commit") != live_commit
            or provenance.get("app_code_sha256") != live_code
        ):
            print(
                "calibration required: the recorded app is not the app being proved "
                f"(record {str(provenance.get('app_commit'))[:12]}/"
                f"{str(provenance.get('app_code_sha256'))[:12]}, live "
                f"{live_commit[:12]}/{live_code[:12]})",
                file=sys.stderr,
            )
            return 1
    evidence = record.get("evidence") or []
    if not evidence:
        print("calibration required: record has no evidence", file=sys.stderr)
        return 1
    base = path.with_suffix(".d")
    results = {}
    for entry in evidence:
        name = entry.get("name")
        stored_hash = entry.get("sha256")
        file_path = base / name
        if not name or not file_path.is_file():
            print(f"calibration required: evidence {name} missing", file=sys.stderr)
            return 1
        if _sha256(file_path) != stored_hash:
            print(f"calibration required: evidence {name} tampered", file=sys.stderr)
            return 1
        results[name] = entry.get("results") or {}
    parsed, error = collect_evidence(base, ceilings, required_rounds)
    if error:
        print(f"calibration required: {error}", file=sys.stderr)
        return 1
    parsed = apply_ab(parsed, record.get("ab_evidence"))
    # The switch is explicit in both directions: this check requires `required_rounds`
    # actual passing rounds in the evidence, whatever the record was written under.
    # The default check therefore refuses a 3-round record (requires 10).
    parsed_real = parsed.get("real_current") or {}
    runs_seen = parsed_real.get("runs")
    if not isinstance(runs_seen, int) or runs_seen < required_rounds:
        print(
            f"calibration required: real-cursor evidence has {runs_seen} rounds but "
            f"this check requires {required_rounds} "
            f"(default {DEFAULT_REQUIRED_CURRENT_ROUNDS}; pass --real-cursor-rounds "
            f"{required_rounds} only as the approved switch)",
            file=sys.stderr,
        )
        return 1
    failures = evidence_failures(parsed)
    if failures:
        print(f"calibration required: failed evidence {failures}", file=sys.stderr)
        return 1
    # `required_runs` labels the rounds a parse required; the stored evidence keeps
    # the label it was written under. The counts and the runs gate above are the
    # proof, so compare everything else exactly and only that label on its own terms.
    if "real_current" in parsed and isinstance(results.get("real_current"), dict):
        stored_label = results["real_current"].get("required_runs")
        if stored_label is not None:
            parsed["real_current"] = {
                **parsed["real_current"],
                "required_runs": stored_label,
            }
    for name, result in parsed.items():
        if name in results and results[name] != result:
            print(f"calibration required: evidence {name} results changed", file=sys.stderr)
            return 1
    visible_memory = record.get("visible_memory") or {}
    app = {
        "app_commit": provenance["app_commit"],
        "app_code_sha256": provenance["app_code_sha256"],
    }
    if visible_memory.get("app") != app:
        print("calibration required: visible memory app identity mismatch", file=sys.stderr)
        return 1
    if not visible_memory.get("passed"):
        print("calibration required: visible memory did not pass", file=sys.stderr)
        return 1
    visible_evidence = parsed.get("settings_visible") or {}
    if visible_memory.get("timing") != visible_evidence.get("numbers"):
        print(
            "calibration required: visible Settings numbers changed or are missing",
            file=sys.stderr,
        )
        return 1
    # The range fields are part of the proof (#176). A record that lost a floor, a maximum or
    # a verdict, or stored one the evidence does not produce, is refused instead of printed as
    # a pass; a None range is never accepted as "no reading to judge".
    for field in (
        "open_mb",
        "open_floor_mb",
        "open_max_mb",
        "open_verdict",
        "after_mb",
        "after_floor_mb",
        "after_max_mb",
        "after_verdict",
    ):
        if visible_memory.get(field) is None:
            print(
                f"calibration required: visible memory {field} is missing",
                file=sys.stderr,
            )
            return 1
        if visible_memory.get(field) != visible_evidence.get(field):
            print(
                f"calibration required: visible memory {field} changed",
                file=sys.stderr,
            )
            return 1
    if visible_memory.get("gate_done") is not True:
        print("calibration required: visible Settings log has no GATE done", file=sys.stderr)
        return 1
    if visible_memory.get("window_level") != "shipped":
        print(
            "calibration required: visible Settings stage did not run at the shipped window level",
            file=sys.stderr,
        )
        return 1
    memory = parsed.get("memory") or {}
    if memory.get("tier") != "deferred-to-visible" or memory.get("certified") is not False:
        print(
            "calibration required: hidden memory is not reported as deferred",
            file=sys.stderr,
        )
        return 1
    digest = key_digest(key)
    print(
        f"calibration OK macos_build={key['macos_build']} key={digest[:16]} "
        f"protocol={key['protocol']} hw={key['hardware']['model']} "
        f"displays={key['display']['count']} "
        f"real_cursor_rounds={runs_seen}/{required_rounds}"
    )
    print(
        f"calibration provenance app_commit={app['app_commit'][:12]} "
        f"app_code_sha256={app['app_code_sha256'][:12]} "
        f"created_at={record.get('created_at', '?')}"
    )
    if live_commit is not None or live_code is not None:
        print(
            f"calibration live app app_commit={(live_commit or '?')[:12]} "
            f"app_code_sha256={(live_code or '?')[:12]} (provenance only; not a key)"
        )
    hidden = memory.get("hidden") or {}
    overhead = memory.get("overhead") or {}
    print(
        "MEMORY certified=visible tier=visible "
        f"open_mb={visible_memory.get('open_mb')} "
        f"open_floor_mb={visible_memory.get('open_floor_mb')} "
        f"open_max_mb={visible_memory.get('open_max_mb')} "
        f"open_verdict={visible_memory.get('open_verdict')} "
        f"close10_mb={visible_memory.get('after_mb')} "
        f"close10_floor_mb={visible_memory.get('after_floor_mb')} "
        f"close10_max_mb={visible_memory.get('after_max_mb')} "
        f"close10_verdict={visible_memory.get('after_verdict')} "
        f"hidden=deferred hidden_open_mb={hidden.get('open_mb')} "
        f"hidden_close10_mb={hidden.get('close10_mb')} "
        f"overhead_open_mb={overhead.get('open_mb')} "
        f"overhead_closed_mb={overhead.get('closed_mb')} "
        "certified_hidden=false"
    )
    visible = (record.get("settings") or {}).get("visible") or {}
    for failure in visible.get("failures") or []:
        if failure.startswith(("target3 ", "target5 ")):
            print(f"TIMING_RESIDUAL {failure} verdict=FAIL (visible; recorded)")
    return 0


def write(
    root,
    key,
    ceilings,
    run_dir,
    app_commit,
    code_sha,
    ab_path,
    required_rounds=DEFAULT_REQUIRED_CURRENT_ROUNDS,
):
    if required_rounds < MIN_REQUIRED_CURRENT_ROUNDS:
        print(
            f"calibration write refused: --real-cursor-rounds needs at least "
            f"{MIN_REQUIRED_CURRENT_ROUNDS} (default {DEFAULT_REQUIRED_CURRENT_ROUNDS})",
            file=sys.stderr,
        )
        return 64
    if not run_dir:
        print("calibration write refused: --run-dir with this run's evidence is required", file=sys.stderr)
        return 1
    run_dir = Path(run_dir).resolve()
    results, error = collect_evidence(run_dir, ceilings, required_rounds)
    if error:
        print(f"calibration write refused: {error}", file=sys.stderr)
        return 1
    ab = parse_ab(Path(ab_path)) if ab_path else None
    results = apply_ab(results, ab)
    failures = evidence_failures(results)
    if failures:
        print(f"calibration write refused: failed evidence {failures}", file=sys.stderr)
        return 1
    path = record_path(root, key)
    evidence_dir = path.with_suffix(".d")
    if evidence_dir.exists():
        shutil.rmtree(evidence_dir)
    evidence_dir.mkdir(parents=True)
    evidence = []
    present, _missing = evidence_files(run_dir)
    for name in present:
        source = run_dir / name
        destination = evidence_dir / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)
        evidence.append(
            {
                "name": name,
                "sha256": _sha256(destination),
                "results": results[_result_key(name)],
            }
        )
    visible = results["settings_visible"]
    memory = results["memory"]
    if memory.get("tier") != "deferred-to-visible" or memory.get("certified") is not False:
        print(
            "calibration write refused: hidden memory was not reported as deferred",
            file=sys.stderr,
        )
        return 1
    load = results.get("hidden_load") or {}
    hidden = results.get("settings_hidden") or {}
    compare = results.get("settings_compare") or {}
    # The visible Settings gate is the timing and memory certifier (ADR 0006). When the fallback
    # bundle also produced the hidden comparison, keep its pair check as the old extra condition;
    # the new path has no hidden Settings gate and does not need one.
    timing_certified = bool(visible.get("passed"))
    if results.get("settings_hidden") is not None or results.get("settings_compare") is not None:
        timing_certified = (
            timing_certified
            and not load.get("sustained_busy")
            and hidden.get("passed", False)
            and compare.get("passed", False)
        )
    if ab and ab.get("passed"):
        timing_certified = True
    app = {"app_commit": app_commit, "app_code_sha256": code_sha}
    record = {
        "schema": SCHEMA,
        "key": key,
        "key_id": key_digest(key),
        "created_at": datetime.now(timezone.utc).isoformat(),
        "ceilings": ceilings,
        "ceilings_sha256": release_ceilings.digest(ceilings),
        "required_real_cursor_rounds": required_rounds,
        "provenance": {
            **app,
            "scenario_sha256": scenario_sha256(root),
            "recorded_by": "scripts/vsession-away-bundle.sh",
        },
        "evidence": evidence,
        "results": results,
        "settings": results.get("settings_compare") or {},
        "memory": {
            "certified_by": "visible",
            "hidden": memory,
            "visible": memory.get("visible"),
            "overhead": memory.get("overhead"),
        },
        "timing_certified": timing_certified,
        "visible_memory": {
            "passed": bool(visible.get("memory_passed")),
            "app": app,
            "open_mb": visible.get("open_mb"),
            "open_floor_mb": visible.get("open_floor_mb"),
            "open_max_mb": visible.get("open_max_mb"),
            "open_verdict": visible.get("open_verdict"),
            "after_mb": visible.get("after_mb"),
            "after_floor_mb": visible.get("after_floor_mb"),
            "after_max_mb": visible.get("after_max_mb"),
            "after_verdict": visible.get("after_verdict"),
            "first_switch_ms": (visible.get("numbers") or {}).get("first_switch_ms"),
            "preview_ms": (visible.get("numbers") or {}).get("preview_ms"),
            "idle_cpu_max": (visible.get("numbers") or {}).get("idle_cpu_max"),
            "timing": visible.get("numbers") or {},
            "gate_done": bool(visible.get("done")),
            "numbers_ok": bool(visible.get("numbers_ok")),
            "window_level": "shipped" if visible.get("shipped_level") else "override",
            "source": "settings-visible.log",
        },
        "ab_evidence": ab,
    }
    if not record["visible_memory"]["passed"]:
        print("calibration write refused: visible Settings memory did not pass", file=sys.stderr)
        return 1
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"calibration written {path}")
    return 0


def _result_key(name):
    return {
        "real-current.txt": "real_current",
        "real-reg154.txt": "real_reg154",
        "settings-visible.log": "settings_visible",
        "settings-hidden/gate.log": "settings_hidden",
        "settings-hidden/summary.json": "hidden_summary",
        "settings-compare.json": "settings_compare",
        "hidden-chain.json": "hidden_chain",
        "settings-hidden/load.log": "hidden_load",
    }[name]


if __name__ == "__main__":
    sys.exit(main())
