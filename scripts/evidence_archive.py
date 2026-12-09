#!/usr/bin/env python3
"""One owner for generated evidence: stored outside the checkout, newest three runs per tier.

The harness writes each run into `<root>/runs/<tier>/<timestamp>-<label>/`. A `run.json` in the
directory is the marker that makes retention safe: `prune` only ever removes run directories that
carry that marker, so a hand-written note or a user's file under the archive root is never
deleted. The repository keeps authored documents, the frozen audit and the small red proofs the
regression ledger cites; raw gate logs, captures and soak output live here.

Defaults (override with `GLANCE_EVIDENCE_ROOT`):

* macOS: `~/Library/Developer/Glance/Evidence`
* other Unix: `${XDG_STATE_HOME:-~/.local/state}/glance/evidence`

This path is deliberately outside the repository and outside the user's read-only archive
store. The live evidence root must be appendable by the harness on the machine that ran it.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import sys
from datetime import datetime, timezone
from pathlib import Path

SCHEMA = 1
TIERS = ("hidden", "visible", "real-cursor", "real-display-perf", "nightly")
DEFAULT_KEEP = 3
RUNS = "runs"


def repository_root() -> Path:
    return Path(__file__).resolve().parent.parent


def _validate_root(path: Path, home: Path) -> Path:
    resolved = path.resolve()
    try:
        resolved.relative_to(repository_root())
    except ValueError:
        pass
    else:
        raise ValueError(f"evidence root must be outside the repository, got {resolved}")
    try:
        resolved.relative_to((home / "archive").resolve())
    except ValueError:
        return resolved
    raise ValueError(f"evidence root must not be under the read-only archive store, got {resolved}")


def root(env=None) -> Path:
    """Resolve the evidence root; never inside the checkout or the read-only archive store."""
    values = os.environ if env is None else env
    home = Path(values.get("HOME") or Path.home())
    override = values.get("GLANCE_EVIDENCE_ROOT", "").strip()
    if override:
        return _validate_root(Path(override).expanduser(), home)
    if sys.platform == "darwin":
        path = home / "Library" / "Developer" / "Glance" / "Evidence"
    else:
        state = values.get("XDG_STATE_HOME", "").strip()
        base = Path(state).expanduser() if state else home / ".local" / "state"
        path = base / "glance" / "evidence"
    return _validate_root(path, home)


def _stamp(now=None) -> str:
    moment = now or datetime.now(timezone.utc)
    return moment.astimezone(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")


def _safe_label(label: str) -> str:
    safe = "".join(ch if ch.isalnum() or ch in "._-" else "-" for ch in label.strip())
    return safe.strip(".-") or "run"


def _write_record(path: Path, tier: str, label: str, now=None) -> dict:
    moment = (now or datetime.now(timezone.utc)).astimezone(timezone.utc)
    record = {
        "schema": SCHEMA,
        "tier": tier,
        "label": _safe_label(label),
        "created_at": moment.isoformat(),
        "repository": str(repository_root()),
    }
    (path / "run.json").write_text(json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return record


def new_run(tier: str, label: str = "run", evidence_root: Path | None = None, now=None) -> Path:
    if tier not in TIERS:
        raise ValueError(f"unknown tier {tier!r}; expected one of {', '.join(TIERS)}")
    base = (evidence_root or root()) / RUNS / tier
    base.mkdir(parents=True, exist_ok=True)
    stamp = _stamp(now)
    path = base / f"{stamp}-{_safe_label(label)}"
    suffix = 1
    while path.exists():
        suffix += 1
        path = base / f"{stamp}-{_safe_label(label)}-{suffix}"
    path.mkdir()
    _write_record(path, tier, label, now)
    prune(evidence_root or root())
    return path


def _records(evidence_root: Path):
    base = evidence_root / RUNS
    if not base.is_dir():
        return
    for tier_dir in sorted(base.iterdir()):
        if not tier_dir.is_dir() or tier_dir.name not in TIERS:
            continue
        for path in tier_dir.iterdir():
            if not path.is_dir() or not (path / "run.json").is_file():
                continue
            try:
                record = json.loads((path / "run.json").read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            if record.get("tier") != tier_dir.name:
                continue
            try:
                created = datetime.fromisoformat(record.get("created_at", ""))
            except ValueError:
                continue
            yield tier_dir.name, created, path


def prune(evidence_root: Path | None = None, keep: int = DEFAULT_KEEP) -> list[Path]:
    """Remove the oldest run directories per tier, keeping `keep` newest in each."""
    base = evidence_root or root()
    if keep < 0:
        raise ValueError("keep must be non-negative")
    removed: list[Path] = []
    by_tier: dict[str, list[tuple[datetime, str, Path]]] = {}
    for tier, created, path in _records(base):
        by_tier.setdefault(tier, []).append((created, path.name, path))
    for tier, runs in by_tier.items():
        runs.sort(reverse=True)
        for _created, _name, path in runs[keep:]:
            shutil.rmtree(path)
            removed.append(path)
    return removed


def archive_run(
    source: Path,
    tier: str,
    label: str = "run",
    evidence_root: Path | None = None,
    now=None,
) -> Path:
    source = Path(source).expanduser()
    if not source.is_dir():
        raise ValueError(f"source run is not a directory: {source}")
    destination = new_run(tier, label, evidence_root=evidence_root, now=now)
    shutil.copytree(source, destination, dirs_exist_ok=True)
    _write_record(destination, tier, label, now)
    return destination


def cmd_root(_args) -> int:
    try:
        print(root())
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    return 0


def cmd_new_run(args) -> int:
    try:
        print(new_run(args.tier, args.label))
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    return 0


def cmd_archive(args) -> int:
    try:
        print(archive_run(Path(args.source), args.tier, args.label))
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    return 0


def cmd_prune(args) -> int:
    try:
        for path in prune(keep=args.keep):
            print(path)
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    return 0


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("root", help="print the evidence root").set_defaults(func=cmd_root)

    new = sub.add_parser("new-run", help="create a run directory and prune its tier")
    new.add_argument("--tier", required=True, choices=TIERS)
    new.add_argument("--label", default="run")
    new.set_defaults(func=cmd_new_run)

    archive = sub.add_parser("archive", help="copy an existing run into the archive")
    archive.add_argument("--tier", required=True, choices=TIERS)
    archive.add_argument("--label", default="run")
    archive.add_argument("--source", required=True)
    archive.set_defaults(func=cmd_archive)

    prune_parser = sub.add_parser("prune", help="retain the newest runs per tier")
    prune_parser.add_argument("--keep", type=int, default=DEFAULT_KEEP)
    prune_parser.set_defaults(func=cmd_prune)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
