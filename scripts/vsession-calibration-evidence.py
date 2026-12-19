#!/usr/bin/env python3
"""The away bundle's inline calibration evidence, extracted and without REG-154.

FAST-135 (user approval 2026-12-08) removed the old-build REG-154 confirmation from the away
run. The rest of the block is unchanged: the real-cursor oracle (real-current.txt), the hidden
chain (hidden-chain.json) and, when the fallback bundle still produced it, the visible-vs-hidden
Settings comparison (settings-compare.json). The script reads the files in `--out DIR`, writes
`DIR/calibration-evidence.json`, prints each flag and exits 0 only when every flag is true.

Run: scripts/vsession-calibration-evidence.py --out DIR --build-id SHA
     [--real-cursor-rounds N]

#164: `--real-cursor-rounds` is the explicit rounds switch, default strictly 10 and
never below 3 (exit 64), mirroring the calibration record's own switch.
"""
import argparse
import json
import re
import sys
from pathlib import Path


def read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return ""


def hidden_checks(path: Path):
    text = read(path)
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
    return checks


def real_current(path: Path):
    text = read(path)
    match = re.search(
        r"REAL_SUMMARY runs=(\d+) keeps=(\d+) takes=(\d+) click=(\d+) row2=(\d+) row0=(\d+) "
        r".*? tab=(\d+) esc=(\d+) gear=(\d+) menu=(\d+)",
        text,
    )
    if not match:
        return None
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
    windows_ok = bool(
        restored and restored.group(5) == "true" and restored.group(6) == "true"
    )
    return {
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


def settings_compare(path: Path):
    try:
        return json.loads(read(path))
    except ValueError:
        return {}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True, help="the away run directory")
    parser.add_argument("--build-id", required=True, help="the certified app executable SHA-256")
    parser.add_argument(
        "--real-cursor-rounds",
        default="10",
        help="required real-cursor rounds (default 10, minimum 3)",
    )
    args = parser.parse_args()
    # Default strictly 10; an explicit switch below 3 is refused (exit 64) before
    # any evidence is read, mirroring check-release.sh and the calibration record.
    if not (args.real_cursor_rounds.isascii() and args.real_cursor_rounds.isdigit()) or int(
        args.real_cursor_rounds
    ) < 3:
        print(
            "calibration evidence refused: --real-cursor-rounds needs at least 3 (default 10)",
            file=sys.stderr,
        )
        return 64
    required_rounds = int(args.real_cursor_rounds)
    out = Path(args.out).resolve()
    if not out.is_dir():
        print(f"calibration evidence refused: not a directory: {out}", file=sys.stderr)
        return 1

    real = real_current(out / "real-current.txt")
    checks = hidden_checks(out / "hidden-chain.json")
    settings = settings_compare(out / "settings-compare.json")
    if real is None:
        print("calibration evidence refused: missing REAL_SUMMARY", file=sys.stderr)
        return 1
    runs = real["runs"]
    flags = {
        "real_cursor": bool(
            real["cursor_restored"]
            and real["user_windows_unchanged"]
            and runs >= required_rounds
        ),
        "keeps": real["keeps"] == runs,
        "takes": real["takes"] == runs,
        "hover_gear": bool(checks.get("gear_opens_settings")) and real["gear"] == runs,
        "menu_settings": bool(checks.get("menu_opens_settings")) and real["menu"] == runs,
        "tab_esc": bool(
            checks.get("tab_moves_focus")
            and checks.get("esc_closes_settings")
            and real["tab"] == runs
            and real["esc"] == runs
        ),
        "sidebar_hover": bool(checks.get("sidebar_hover_changes"))
        and real["row2"] == runs,
    }
    payload = {
        "schema": 1,
        "build_id": args.build_id,
        "runs": runs,
        "required_real_cursor_rounds": required_rounds,
        "calibration": flags,
        "settings": settings,
    }
    (out / "calibration-evidence.json").write_text(
        json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print("CALIBRATION evidence " + " ".join(f"{k}={v}" for k, v in flags.items()))
    return 0 if all(flags.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
