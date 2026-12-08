#!/usr/bin/env python3
"""Read the one authoritative ceilings file (ADR 0006).

`release.toml` at the repository root is the user approval. The product compiles it in with
`crates/glance-core/build.rs`; this module is the shell/Python side of the same file, so the
gate scripts never carry a second copy of a ceiling. Every approved key is required: a missing,
malformed or unexpected key is refused by name instead of falling back to a number in code.
Memory limits are ranges: `<name>_floor_mb` is the development goal (below it is good) and
`<name>_mb` is the enforced maximum; a floor above its maximum is refused by name.

The parser is deliberately a small TOML subset (tables, `key = number|string|bool`) because
the gate must run under the macOS system Python 3.9, which has no `tomllib`. The real file is
the accepted input; do not grow the grammar without a test.
"""
import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

SCHEMA = 1
ROOT_DEFAULT = Path(__file__).resolve().parent.parent
FILE_NAME = "release.toml"

# Every ceiling, in its gate unit (MiB, milliseconds or dropped frames). Memory limits are
# ranges: `<name>_floor_mb` is the development goal, `<name>_mb` the enforced maximum.
REQUIRED = {
    "settings.memory.open_mb": float,
    "settings.memory.open_floor_mb": float,
    "settings.memory.closed_mb": float,
    "settings.memory.closed_floor_mb": float,
    "settings.memory.graphics_mb": float,
    "settings.latency.first_switch_ms": int,
    "settings.latency.first_switch_drops": int,
    "settings.latency.first_switch_commit_ms": int,
    "settings.latency.standard_switch_ms": int,
    "settings.latency.standard_switch_commit_ms": int,
    "settings.latency.standard_switch_drops": int,
    "settings.latency.preview_ms": int,
    "settings.latency.preview_drops": int,
    "notch.memory.deep_dormant_mb": float,
    "notch.memory.deep_dormant_floor_mb": float,
    "notch.memory.warm_dormant_mb": float,
    "notch.memory.warm_dormant_floor_mb": float,
    "notch.memory.compact_mb": float,
    "notch.memory.compact_floor_mb": float,
    "notch.memory.expanded_mb": float,
    "notch.memory.expanded_floor_mb": float,
    "notch.memory.warmed_deep_dormant_mb": float,
    "notch.memory.warmed_deep_dormant_floor_mb": float,
}
CEILING_TABLES = ("settings.memory", "settings.latency", "notch.memory")

# One memory maximum -> its floor. Below the floor is good; only above the maximum is a failure.
MEMORY_FLOORS = {
    "settings.memory.open_mb": "settings.memory.open_floor_mb",
    "settings.memory.closed_mb": "settings.memory.closed_floor_mb",
    "notch.memory.deep_dormant_mb": "notch.memory.deep_dormant_floor_mb",
    "notch.memory.warm_dormant_mb": "notch.memory.warm_dormant_floor_mb",
    "notch.memory.compact_mb": "notch.memory.compact_floor_mb",
    "notch.memory.expanded_mb": "notch.memory.expanded_floor_mb",
    "notch.memory.warmed_deep_dormant_mb": "notch.memory.warmed_deep_dormant_floor_mb",
}

# One release-gate stage -> the ceiling it is measured against.
STAGE_CEILINGS = {
    "warm_dormant": "notch.memory.warm_dormant_mb",
    "deep_dormant": "notch.memory.deep_dormant_mb",
    "compact_music": "notch.memory.compact_mb",
    "compact_music_warm": "notch.memory.compact_mb",
    "compact_playing": "notch.memory.compact_mb",
    "expanded": "notch.memory.expanded_mb",
    "settings_open": "settings.memory.open_mb",
    "settings_open_warm": "settings.memory.open_mb",
    "settings_closed": "settings.memory.closed_mb",
    "settings_closed_warm": "settings.memory.closed_mb",
    "post_churn_deep_dormant": "notch.memory.warmed_deep_dormant_mb",
}


class CeilingsError(Exception):
    """The committed ceilings file is missing, malformed or not the approved shape."""


def _strip_comment(line):
    quote = None
    for index, character in enumerate(line):
        if quote is not None:
            if character == quote and line[index - 1] != "\\":
                quote = None
        elif character in ("'", '"'):
            quote = character
        elif character == "#":
            return line[:index]
    return line


def _value(text, line_number):
    text = text.strip()
    if text in ("true", "false"):
        return text == "true"
    if text.startswith('"') and text.endswith('"') and len(text) >= 2:
        try:
            return json.loads(text)
        except ValueError as error:
            raise CeilingsError(f"invalid string on line {line_number}: {error}")
    if re.fullmatch(r"[+-]?\d+", text):
        return int(text)
    if re.fullmatch(r"[+-]?(\d+\.\d*|\.\d+|\d+)([eE][+-]?\d+)?", text):
        return float(text)
    raise CeilingsError(f"unsupported value on line {line_number}: {text}")


def _parse(text):
    document = {}
    table = document
    for line_number, raw in enumerate(text.splitlines(), 1):
        line = _strip_comment(raw).strip()
        if not line:
            continue
        if line.startswith("[") and line.endswith("]"):
            parts = [part.strip() for part in line[1:-1].strip().split(".")]
            if not parts or any(not part for part in parts):
                raise CeilingsError(f"invalid table on line {line_number}: {line}")
            table = document
            for part in parts:
                table = table.setdefault(part, {})
                if not isinstance(table, dict):
                    raise CeilingsError(
                        f"table {line[1:-1]} collides with a value on line {line_number}"
                    )
            continue
        if "=" not in line:
            raise CeilingsError(f"expected key = value on line {line_number}: {line}")
        key, raw_value = line.split("=", 1)
        key = key.strip()
        if not key:
            raise CeilingsError(f"empty key on line {line_number}")
        table[key] = _value(raw_value, line_number)
    return document


def _lookup(document, path):
    value = document
    for part in path.split("."):
        if not isinstance(value, dict) or part not in value:
            raise CeilingsError(f"{FILE_NAME} is missing the ceiling {path}")
        value = value[part]
    return value


def _reject_unknown_keys(document):
    for table_path in CEILING_TABLES:
        table = _lookup(document, table_path)
        if not isinstance(table, dict):
            raise CeilingsError(f"{FILE_NAME} [{table_path}] must be a table")
        known = {
            key for key in REQUIRED if key.rsplit(".", 1)[0] == table_path
        }
        for key in table:
            full = f"{table_path}.{key}"
            if full not in known:
                raise CeilingsError(f"{FILE_NAME} has an unexpected ceiling {full}")


def parse(text):
    """Parses ceilings from `text`; every required key must be present with its unit."""
    document = _parse(text)
    schema = document.get("schema")
    if schema != SCHEMA:
        raise CeilingsError(f"{FILE_NAME} schema must be {SCHEMA}, got {schema!r}")
    _reject_unknown_keys(document)
    ceilings = {}
    for path, kind in REQUIRED.items():
        value = _lookup(document, path)
        if isinstance(value, bool):
            raise CeilingsError(f"{FILE_NAME} ceiling {path} must be {kind.__name__}")
        if kind is float and isinstance(value, int):
            value = float(value)
        if not isinstance(value, kind):
            raise CeilingsError(f"{FILE_NAME} ceiling {path} must be {kind.__name__}")
        if kind is float:
            if value != value or value < 0 or value in (float("inf"), float("-inf")):
                raise CeilingsError(f"{FILE_NAME} ceiling {path} must be finite and non-negative")
        elif value < 0:
            raise CeilingsError(f"{FILE_NAME} ceiling {path} must be non-negative")
        ceilings[path] = value
    for max_path, floor_path in MEMORY_FLOORS.items():
        floor = ceilings[floor_path]
        maximum = ceilings[max_path]
        if floor > maximum:
            raise CeilingsError(
                f"{FILE_NAME} {floor_path} ({floor}) must not exceed {max_path} ({maximum})"
            )
    return ceilings


def load(root=ROOT_DEFAULT):
    """Loads `<root>/release.toml` (the committed file, never a default)."""
    path = Path(root) / FILE_NAME
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as error:
        raise CeilingsError(f"cannot read {path}: {error}")
    return parse(text)


def digest(ceilings):
    """Stable digest of the approved numbers, stored with a calibration record."""
    payload = json.dumps(ceilings, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(payload).hexdigest()


def classify(measured_mb, floor_mb, max_mb):
    """The one memory-range classification: at/below floor, above floor, or over maximum."""
    if measured_mb <= floor_mb:
        return "within"
    if measured_mb <= max_mb:
        return "above_floor"
    return "over"


def memory_range(ceilings, max_path):
    """The (floor, maximum) pair for one memory maximum key."""
    if max_path not in MEMORY_FLOORS:
        raise CeilingsError(f"{FILE_NAME} has no memory range for {max_path}")
    return ceilings[MEMORY_FLOORS[max_path]], ceilings[max_path]


def stage_ceiling(stage, ceilings=None):
    """The committed ceiling for one release-gate stage."""
    if stage not in STAGE_CEILINGS:
        raise CeilingsError(f"no release.toml ceiling is defined for gate stage {stage!r}")
    ceilings = load() if ceilings is None else ceilings
    return ceilings[STAGE_CEILINGS[stage]]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=str(ROOT_DEFAULT))
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--json", action="store_true")
    group.add_argument("--get", metavar="PATH")
    group.add_argument("--stage-ceiling", metavar="STAGE")
    group.add_argument("--digest", action="store_true")
    group.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    try:
        ceilings = load(args.root)
        if args.json:
            print(json.dumps(ceilings, indent=2, sort_keys=True))
        elif args.get:
            if args.get not in ceilings:
                raise CeilingsError(f"{FILE_NAME} has no ceiling {args.get}")
            print(ceilings[args.get])
        elif args.stage_ceiling:
            print(stage_ceiling(args.stage_ceiling, ceilings))
        elif args.digest:
            print(digest(ceilings))
        else:
            print(
                f"release.toml OK ceilings={len(ceilings)} digest={digest(ceilings)[:16]}"
            )
        return 0
    except CeilingsError as error:
        print(f"release ceilings refused: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
