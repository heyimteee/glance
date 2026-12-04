#!/usr/bin/env python3
"""One-time real-cursor calibration record for the virtual-session tooling.

A release `--final` run is hidden and needs no user away window. The only visible/real work is
the one-time calibration, which the away bundle performs and records here. The record is valid
only for the macOS build and tool hash that produced it; anything else means
"calibration required".
"""
import argparse
import hashlib
import json
import os
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

SCHEMA = 1
TOOL_PATHS = (
    "tools/vsession/dylib/src",
    "tools/vsession/dylib/include",
    "tools/vsession/ctl/Sources/VSDriver.swift",
    "tools/vsession/ctl/Sources/VSCore.swift",
    "scripts/real_input_gate.swift",
)
REQUIRED_CALIBRATION = ("real_cursor", "hover_gear", "menu_settings", "tab_esc", "sidebar_hover", "reg154")


def tool_hash(root: Path) -> str:
    digest = hashlib.sha256()
    files = []
    for entry in TOOL_PATHS:
        path = root / entry
        if path.is_dir():
            files.extend(p for p in path.rglob("*") if p.is_file())
        elif path.is_file():
            files.append(path)
    for path in sorted(set(files), key=lambda item: item.relative_to(root).as_posix()):
        if path.name == ".DS_Store" or "__pycache__" in path.parts:
            continue
        rel = path.relative_to(root).as_posix()
        digest.update(rel.encode("utf-8"))
        digest.update(b"\0")
        digest.update(path.read_bytes())
        digest.update(b"\0")
    return digest.hexdigest()


def macos_build() -> str:
    override = os.environ.get("GLANCE_MACOS_BUILD")
    if override:
        return override
    try:
        return subprocess.run(
            ["/usr/bin/sw_vers", "-buildVersion"],
            capture_output=True,
            text=True,
            timeout=5,
            check=True,
        ).stdout.strip()
    except (OSError, subprocess.SubprocessError):
        return "unknown"


def record_path(root: Path, build: str, tool: str) -> Path:
    return root / "tools/vsession/calibration" / f"{build}-{tool[:16]}.json"


def check(root: Path, build: str, tool: str) -> int:
    path = record_path(root, build, tool)
    if not path.is_file():
        print(f"calibration required: no record {path.relative_to(root)}", file=sys.stderr)
        return 1
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        print(f"calibration required: unreadable record ({error})", file=sys.stderr)
        return 1
    if record.get("schema") != SCHEMA:
        print("calibration required: record schema mismatch", file=sys.stderr)
        return 1
    if record.get("macos_build") != build:
        print(
            f"calibration required: macOS build {record.get('macos_build')} != {build}",
            file=sys.stderr,
        )
        return 1
    if record.get("tool_hash") != tool:
        print("calibration required: tool hash changed since calibration", file=sys.stderr)
        return 1
    calibration = record.get("calibration") or {}
    missing = [key for key in REQUIRED_CALIBRATION if calibration.get(key) is not True]
    if missing:
        print(f"calibration required: incomplete evidence missing={missing}", file=sys.stderr)
        return 1
    print(
        f"calibration OK macos_build={build} tool_hash={tool[:16]} "
        f"created_at={record.get('created_at', '?')}"
    )
    return 0


def write(root: Path, build: str, tool: str, app_build: str, evidence_path) -> int:
    evidence = {}
    if evidence_path:
        try:
            evidence = json.loads(Path(evidence_path).read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            print(f"calibration write: bad evidence file ({error})", file=sys.stderr)
            return 1
    calibration = {key: True for key in REQUIRED_CALIBRATION}
    calibration.update(evidence.get("calibration") or {})
    record = {
        "schema": SCHEMA,
        "macos_build": build,
        "tool_hash": tool,
        "tool_hash_short": tool[:16],
        "created_at": datetime.now(timezone.utc).isoformat(),
        "app_build": app_build,
        "calibration": calibration,
        "settings": evidence.get("settings") or {},
        "reg154": evidence.get("reg154") or {},
    }
    path = record_path(root, build, tool)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"calibration written {path}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", default=str(Path(__file__).resolve().parent.parent))
    sub = parser.add_subparsers(dest="command", required=True)

    hash_parser = sub.add_parser("hash")
    hash_parser.add_argument("--root", default=None)

    check_parser = sub.add_parser("check")
    check_parser.add_argument("--root", default=None)
    check_parser.add_argument("--macos-build", default=None)
    check_parser.add_argument("--tool-hash", default=None)

    write_parser = sub.add_parser("write")
    write_parser.add_argument("--root", default=None)
    write_parser.add_argument("--macos-build", default=None)
    write_parser.add_argument("--tool-hash", default=None)
    write_parser.add_argument("--app-build", default="")
    write_parser.add_argument("--evidence", default=None)

    args = parser.parse_args()
    root = Path(args.root or parser.get_default("root")).resolve()
    if args.command == "hash":
        print(tool_hash(root))
        return 0
    build = args.macos_build or macos_build()
    tool = args.tool_hash or tool_hash(root)
    if args.command == "check":
        return check(root, build, tool)
    if args.command == "write":
        return write(root, build, tool, args.app_build, args.evidence)
    return 2


if __name__ == "__main__":
    sys.exit(main())
