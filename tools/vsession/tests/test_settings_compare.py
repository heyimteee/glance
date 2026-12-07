#!/usr/bin/env python3
"""Behavioural tests for the hidden-vs-visible Settings comparison (REG-T109-1).

The visible run certifies memory; the hidden measurement is reported with its offset and is
never compared against a +10 MB allowance or counted as a pass (ADR 0006 section 5).
"""
# REG-T109-1: see docs/regressions.md
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-settings-compare.py"

VISIBLE = """GATE open_ms=40 first_frame_ms=80
GATE switch tab=1 changed_ms=Some(8) visible_ms=8 dropped_frames=0 max_drop=0 main_block_ms=2
GATE switch tab=2 changed_ms=Some(7) visible_ms=7 dropped_frames=0 max_drop=0 main_block_ms=2
GATE switch tab=0 changed_ms=Some(6) visible_ms=6 dropped_frames=0 max_drop=0 main_block_ms=2
GATE toggle preview=false enabled=true visible_ms=8 send_ms=1 commit_ms=1 frame_gaps=0
GATE idle pane=0 cpu_pct=0.010
GATE baseline_mb=15.66
GATE memory_open_mb=26.22 open_graphics_mb=0.00
GATE close10_mb=23.72 graphics_mb=0.00
GATE memory_close closed=true after_mb=22.70
GATE PASS
"""

HIDDEN = """GATE open_ms=45 first_frame_ms=90
GATE switch tab=1 changed_ms=Some(9) visible_ms=9 dropped_frames=0 max_drop=0 main_block_ms=2
GATE switch tab=2 changed_ms=Some(8) visible_ms=8 dropped_frames=0 max_drop=0 main_block_ms=2
GATE switch tab=0 changed_ms=Some(7) visible_ms=7 dropped_frames=0 max_drop=0 main_block_ms=2
GATE toggle preview=false enabled=true visible_ms=9 send_ms=1 commit_ms=1 frame_gaps=0
GATE idle pane=0 cpu_pct=0.020
GATE baseline_mb=21.55
GATE memory_open_mb=41.27 open_graphics_mb=0.00
GATE close10_mb=40.39 graphics_mb=0.00
GATE memory_close closed=true after_mb=40.39
GATE fail=target7 open_mb=41.27 ceiling=28.00
GATE fail=target7 after_mb=40.39 ceiling=24.40 baseline=21.55
GATE FAIL count=2
GATE done
"""

LOAD = "GATE_LOAD_SUMMARY samples=100 busy_samples=5 max_other_cpu_pct=3.00 mean_other_cpu_pct=1.00 max_load1=0.40 busy=false\n"


def run(visible, hidden, load=LOAD, *extra):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        visible_path = root / "visible.log"
        hidden_path = root / "hidden.log"
        load_path = root / "load.log"
        out = root / "compare.json"
        visible_path.write_text(visible, encoding="utf-8")
        hidden_path.write_text(hidden, encoding="utf-8")
        load_path.write_text(load, encoding="utf-8")
        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--visible", str(visible_path),
                "--hidden", str(hidden_path),
                "--hidden-load", str(load_path),
                "--out", str(out),
                *extra,
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        payload = json.loads(out.read_text()) if out.is_file() else {}
        return result, payload


class SettingsCompareMemoryTierTest(unittest.TestCase):
    def test_hidden_memory_delta_is_deferred_not_failed_at_ten_mb(self):
        result, payload = run(VISIBLE, HIDDEN)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(payload["passed"])
        self.assertEqual(payload["failures"], [])
        memory = payload["memory"]
        self.assertEqual(memory["tier"], "deferred-to-visible")
        self.assertIs(memory["certified"], False)
        self.assertAlmostEqual(memory["overhead"]["open_mb"], 15.05, places=2)
        self.assertAlmostEqual(memory["overhead"]["closed_mb"], 16.67, places=2)
        self.assertIn("target7 open_mb=41.27 ceiling=28.00", memory["failures"])
        metrics = {row["metric"] for row in payload["rows"]}
        self.assertNotIn("open_mb", metrics, "memory is evidence, not a comparison row")
        self.assertNotIn("close10_mb", metrics)
        self.assertIn("open_ms", metrics)

    def test_hidden_timing_overrun_still_fails_the_comparison(self):
        slow = HIDDEN.replace("GATE open_ms=45", "GATE open_ms=120")
        result, payload = run(VISIBLE, slow)
        self.assertEqual(result.returncode, 1)
        self.assertIn("open_ms", payload["failures"])
        self.assertEqual(payload["memory"]["tier"], "deferred-to-visible")

    def test_a_missing_hidden_measurement_fails_closed(self):
        missing = HIDDEN.replace("GATE memory_open_mb=41.27 open_graphics_mb=0.00\n", "")
        result, payload = run(VISIBLE, missing)
        self.assertEqual(result.returncode, 1)
        self.assertFalse(payload["passed"])
        self.assertIn("open_mb", payload["missing"])


if __name__ == "__main__":
    unittest.main()
