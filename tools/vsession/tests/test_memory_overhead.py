#!/usr/bin/env python3
"""Behavioural tests for the paired hidden-memory measurement (REG-T109-1).

The tool reports a measurement, never a certification: it needs at least two hidden runs of
the same build and, when a same-build visible log is supplied, reports the measured offset.
Without a visible reference the offset is explicitly unavailable, not zero.
"""
# REG-T109-1: see docs/regressions.md
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-memory-overhead.py"
APP = "a" * 64

HIDDEN_A = """GATE baseline_mb=21.59
GATE memory_open_mb=41.77 open_graphics_mb=0.00
GATE close10_mb=40.88 graphics_mb=0.00
GATE memory_close closed=true after_mb=40.88
GATE fail=target7 open_mb=41.77 ceiling=28.00
GATE done
"""
HIDDEN_B = """GATE baseline_mb=21.81
GATE memory_open_mb=40.39 open_graphics_mb=0.00
GATE close10_mb=38.42 graphics_mb=0.00
GATE memory_close closed=true after_mb=38.42
GATE fail=target7 open_mb=40.39 ceiling=28.00
GATE done
"""
VISIBLE = """GATE baseline_mb=15.33
GATE memory_open_mb=26.14 open_graphics_mb=0.00
GATE close10_mb=23.67 graphics_mb=0.00
GATE memory_close closed=true after_mb=22.70
GATE PASS
GATE done
"""


def run(*hidden, visible=None):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        args = [sys.executable, str(SCRIPT), "--app-sha256", APP]
        for index, text in enumerate(hidden):
            path = root / f"hidden-{index}.log"
            path.write_text(text, encoding="utf-8")
            args += ["--hidden-log", str(path)]
        if visible is not None:
            path = root / "visible.log"
            path.write_text(visible, encoding="utf-8")
            args += ["--visible-log", str(path)]
        out = root / "overhead.json"
        result = subprocess.run(
            [*args, "--out", str(out)], capture_output=True, text=True, check=False
        )
        payload = json.loads(out.read_text()) if out.is_file() else {}
        return result, payload


class MemoryOverheadTest(unittest.TestCase):
    def test_two_hidden_runs_and_a_visible_reference_report_an_offset(self):
        result, payload = run(HIDDEN_A, HIDDEN_B, visible=VISIBLE)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("MEMORY_OVERHEAD", result.stdout)
        self.assertEqual(payload["method"], "paired-hidden-runs")
        self.assertEqual(payload["runs"], 2)
        self.assertIs(payload["certified"], False)
        self.assertEqual(payload["app_sha256"], APP)
        self.assertAlmostEqual(payload["spread"]["open_mb"]["min"], 40.39)
        self.assertAlmostEqual(payload["spread"]["open_mb"]["max"], 41.77)
        self.assertAlmostEqual(payload["spread"]["open_mb"]["range"], 1.38)
        # Offsets are computed per hidden run against the same visible reference.
        self.assertAlmostEqual(payload["offset"]["open_mb"]["min"], 14.25, places=2)
        self.assertAlmostEqual(payload["offset"]["open_mb"]["max"], 15.63, places=2)
        self.assertAlmostEqual(payload["offset"]["closed_mb"]["mean"], 15.98, places=2)
        self.assertIn("never certif", payload["note"])

    def test_without_a_visible_reference_the_offset_is_unavailable_not_zero(self):
        result, payload = run(HIDDEN_A, HIDDEN_B)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIsNone(payload["offset"])
        self.assertIn("unavailable=no-visible-reference", result.stdout)

    def test_one_hidden_run_is_not_a_paired_measurement(self):
        result, payload = run(HIDDEN_A)
        self.assertEqual(result.returncode, 2)
        self.assertIn("at least 2", result.stderr)
        self.assertEqual(payload, {})

    def test_a_missing_memory_number_is_refused(self):
        result, _ = run(HIDDEN_A.replace("GATE memory_open_mb=41.77 open_graphics_mb=0.00\n", ""), HIDDEN_B)
        self.assertEqual(result.returncode, 1)
        self.assertIn("open_mb", result.stderr)


if __name__ == "__main__":
    unittest.main()
