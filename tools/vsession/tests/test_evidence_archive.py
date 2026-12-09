#!/usr/bin/env python3
"""Generated evidence lives outside the checkout, one run per harness run, newest three per tier.

The archive is the only owner of evidence paths. A run directory carries `run.json` so retention
can never delete an arbitrary directory that happens to sit under the archive root.
"""
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/evidence_archive.py"


def helper():
    spec = importlib.util.spec_from_file_location("evidence_archive", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def run(*args, env=None):
    merged = dict(os.environ)
    merged.update(env or {})
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        cwd=str(ROOT),
        env=merged,
        check=False,
    )


class EvidenceArchiveTest(unittest.TestCase):
    def test_default_root_is_outside_the_repository_and_the_read_only_archive(self):
        with tempfile.TemporaryDirectory() as home, tempfile.TemporaryDirectory() as state:
            env = {"HOME": home, "XDG_STATE_HOME": state}
            path = Path(helper().root(env))
            self.assertFalse(path.is_relative_to(ROOT))
            self.assertFalse(path.is_relative_to((Path(home) / "archive").resolve()))
            if sys.platform == "darwin":
                expected = Path(home) / "Library" / "Developer" / "Glance" / "Evidence"
            else:
                expected = Path(state) / "glance" / "evidence"
            self.assertEqual(path, expected.resolve())

    def test_override_under_the_read_only_archive_is_refused(self):
        with tempfile.TemporaryDirectory() as home:
            output = run(
                "new-run",
                "--tier",
                "hidden",
                env={
                    "HOME": home,
                    "GLANCE_EVIDENCE_ROOT": str(Path(home) / "archive" / "glance-evidence"),
                },
            )
            self.assertEqual(output.returncode, 2)
            self.assertIn("read-only", output.stderr)

    def test_override_root_wins(self):
        with tempfile.TemporaryDirectory() as override:
            output = run("root", env={"GLANCE_EVIDENCE_ROOT": override})
            self.assertEqual(output.returncode, 0, output.stderr)
            self.assertEqual(Path(output.stdout.strip()), Path(override).resolve())

    def test_override_inside_the_repository_is_refused(self):
        output = run("new-run", "--tier", "hidden", env={"GLANCE_EVIDENCE_ROOT": str(ROOT / "target" / "evidence")})
        self.assertEqual(output.returncode, 2)
        self.assertIn("outside the repository", output.stderr)

    def test_new_run_writes_run_metadata_under_its_tier(self):
        with tempfile.TemporaryDirectory() as root:
            output = run("new-run", "--tier", "hidden", "--label", "gate", env={"GLANCE_EVIDENCE_ROOT": root})
            self.assertEqual(output.returncode, 0, output.stderr)
            path = Path(output.stdout.strip())
            self.assertEqual(path.parent.name, "hidden")
            record = json.loads((path / "run.json").read_text(encoding="utf-8"))
            self.assertEqual(record["tier"], "hidden")
            self.assertEqual(record["label"], "gate")
            self.assertIn("created_at", record)

    def test_retention_keeps_the_newest_three_runs_per_tier(self):
        with tempfile.TemporaryDirectory() as root:
            module = helper()
            tier_root = Path(root) / "runs"
            paths = []
            for index in range(5):
                path = tier_root / "hidden" / f"2026-12-0{index + 1}T00-00-00Z-run"
                path.mkdir(parents=True)
                (path / "run.json").write_text(
                    json.dumps(
                        {
                            "schema": 1,
                            "tier": "hidden",
                            "label": "run",
                            "created_at": f"2026-12-0{index + 1}T00:00:00+00:00",
                        }
                    ),
                    encoding="utf-8",
                )
                paths.append(path)
            other = tier_root / "visible" / "2026-12-01T00-00-00Z-run"
            other.mkdir(parents=True)
            (other / "run.json").write_text(
                json.dumps(
                    {
                        "schema": 1,
                        "tier": "visible",
                        "label": "run",
                        "created_at": "2026-12-01T00:00:00+00:00",
                    }
                ),
                encoding="utf-8",
            )
            module.prune(Path(root), keep=3)
            remaining = sorted(path.name for path in (tier_root / "hidden").iterdir())
            self.assertEqual(
                remaining,
                [
                    "2026-12-03T00-00-00Z-run",
                    "2026-12-04T00-00-00Z-run",
                    "2026-12-05T00-00-00Z-run",
                ],
            )
            self.assertTrue(other.is_dir(), "retention must be per tier")

    def test_prune_never_deletes_a_directory_without_run_metadata(self):
        with tempfile.TemporaryDirectory() as root:
            stray = Path(root) / "runs" / "hidden" / "keep-me"
            stray.mkdir(parents=True)
            (stray / "notes.txt").write_text("hand-written\n", encoding="utf-8")
            for index in range(5):
                path = Path(root) / "runs" / "hidden" / f"2026-12-0{index + 1}T00-00-00Z-run"
                path.mkdir()
                (path / "run.json").write_text(
                    json.dumps(
                        {
                            "schema": 1,
                            "tier": "hidden",
                            "label": "run",
                            "created_at": f"2026-12-0{index + 1}T00:00:00+00:00",
                        }
                    ),
                    encoding="utf-8",
                )
            helper().prune(Path(root), keep=3)
            self.assertTrue(stray.is_dir())

    def test_archive_copies_a_source_run_and_prunes(self):
        with tempfile.TemporaryDirectory() as root, tempfile.TemporaryDirectory() as source:
            source_path = Path(source)
            (source_path / "gate.log").write_text("GATE PASS\n", encoding="utf-8")
            (source_path / "nested").mkdir()
            (source_path / "nested" / "capture.txt").write_text("pixels\n", encoding="utf-8")
            for index in range(4):
                args = ["archive", "--tier", "visible", "--label", f"away-{index}", "--source", source]
                output = run(*args, env={"GLANCE_EVIDENCE_ROOT": root})
                self.assertEqual(output.returncode, 0, output.stderr)
            runs = sorted((Path(root) / "runs" / "visible").iterdir())
            self.assertEqual(len(runs), 3)
            newest = runs[-1]
            self.assertEqual((newest / "gate.log").read_text(encoding="utf-8"), "GATE PASS\n")
            self.assertEqual((newest / "nested" / "capture.txt").read_text(encoding="utf-8"), "pixels\n")
            self.assertEqual(json.loads((newest / "run.json").read_text(encoding="utf-8"))["label"], "away-3")

    def test_nightly_tier_is_kept_separate_from_hidden_gate_evidence(self):
        with tempfile.TemporaryDirectory() as root:
            hidden = []
            for index in range(4):
                output = run(
                    "new-run", "--tier", "hidden", "--label", f"gate-{index}",
                    env={"GLANCE_EVIDENCE_ROOT": root},
                )
                self.assertEqual(output.returncode, 0, output.stderr)
                hidden.append(Path(output.stdout.strip()))
            nightly = []
            for index in range(4):
                output = run(
                    "new-run", "--tier", "nightly", "--label", f"night-{index}",
                    env={"GLANCE_EVIDENCE_ROOT": root},
                )
                self.assertEqual(output.returncode, 0, output.stderr)
                nightly.append(Path(output.stdout.strip()))
            hidden_runs = sorted((Path(root) / "runs" / "hidden").iterdir())
            nightly_runs = sorted((Path(root) / "runs" / "nightly").iterdir())
            self.assertEqual(len(hidden_runs), 3, "nightly must not prune hidden gate runs")
            self.assertEqual(len(nightly_runs), 3, "nightly keeps its own newest three")
            self.assertTrue(all(path.parent.name == "hidden" for path in hidden))
            self.assertTrue(all(path.parent.name == "nightly" for path in nightly))

    def test_unknown_tier_is_refused(self):
        with tempfile.TemporaryDirectory() as root:
            output = run("new-run", "--tier", "weekly", env={"GLANCE_EVIDENCE_ROOT": root})
            self.assertEqual(output.returncode, 2)
            self.assertIn("tier", output.stderr)


if __name__ == "__main__":
    unittest.main()
