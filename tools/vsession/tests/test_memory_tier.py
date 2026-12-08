#!/usr/bin/env python3
"""Behavioural tests for the honest memory tier (REG-T109-1).

Hidden runs measure memory; only the visible tier certifies it (ADR 0006 section 5). A hidden
memory failure is deferred: the line and the number stay in the evidence, but it is never
reported as a pass and never silently dropped.
"""
# REG-T109-1: see docs/regressions.md
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))

import vsession_memory_tier as tier  # noqa: E402

HIDDEN = """GATE start pid=1
GATE baseline_mb=21.55 baseline_resident_mb=91.31
GATE memory_open_mb=41.27 memory_open_resident_mb=119.94 open_graphics_mb=0.00 memory_pane_graphics_mb=0.00
GATE close10_mb=40.39 graphics_mb=0.00
GATE memory_close closed=true close_ms=63005 after_mb=40.39 cpu_total_s=1.96
GATE fail=target7 open_mb=41.27 ceiling=28.00
GATE fail=target7 after_mb=40.39 ceiling=24.40 baseline=21.55
GATE fail=target7 cycle=2 closed_mb=43.00 first_close=40.39
GATE fail=target7 three_cycle_growth=2.61 first_close=40.39 last=43.00
GATE fail=target3 tab=1 dropped_frames=2 max_drop=13 ceiling=1
GATE FAIL count=5
GATE done
"""
VISIBLE = """GATE start pid=2
GATE baseline_mb=15.66 baseline_resident_mb=90.61
GATE open_ms=20 first_frame_ms=30
GATE switch tab=1 changed_ms=Some(12) visible_ms=12 dropped_frames=1 max_drop_ms=3
GATE switch tab=2 changed_ms=Some(10) visible_ms=10 dropped_frames=0 max_drop_ms=0
GATE switch tab=0 changed_ms=Some(9) visible_ms=9 dropped_frames=0 max_drop_ms=0
GATE toggle preview=true enabled=true visible_ms=15 send_ms=1 commit_ms=1 frame_gaps=2
GATE idle pane=0 cpu_pct=0.100 seconds=10 pointer_inside=false threads=[]
GATE idle pane=1 cpu_pct=0.050 seconds=10 pointer_inside=false threads=[]
GATE idle pane=2 cpu_pct=0.070 seconds=10 pointer_inside=false threads=[]
GATE level_open level=Some(0) expected=0
GATE memory_open_mb=26.22 memory_open_resident_mb=121.62 open_graphics_mb=0.00 memory_pane_graphics_mb=0.00
GATE close10_mb=23.72 graphics_mb=0.00
GATE memory_close closed=true close_ms=63000 after_mb=22.70 cpu_total_s=1.96
GATE PASS
GATE done
"""


def gate_failures(text):
    return tier.gate_failures(text)


class MemoryTierTest(unittest.TestCase):
    def test_hidden_memory_failures_are_deferred_and_still_reported(self):
        contract, deferred = tier.split_gate_failures(gate_failures(HIDDEN))
        self.assertEqual(
            deferred,
            [
                "target7 open_mb=41.27 ceiling=28.00",
                "target7 after_mb=40.39 ceiling=24.40 baseline=21.55",
                "target7 cycle=2 closed_mb=43.00 first_close=40.39",
                "target7 three_cycle_growth=2.61 first_close=40.39 last=43.00",
            ],
        )
        self.assertEqual(
            contract, ["target3 tab=1 dropped_frames=2 max_drop=13 ceiling=1"]
        )

    def test_a_broken_ceiling_read_is_not_mistaken_for_a_memory_number(self):
        # A missing release.toml or an unreadable ceiling is a contract failure, not evidence
        # that can be deferred.
        contract, deferred = tier.split_gate_failures(
            ["target7 release.toml is missing the ceiling settings.memory.open_mb"]
        )
        self.assertEqual(deferred, [])
        self.assertEqual(
            contract,
            ["target7 release.toml is missing the ceiling settings.memory.open_mb"],
        )

    def test_hidden_memory_is_deferred_with_a_measured_overhead(self):
        verdict = tier.describe_hidden_memory(HIDDEN, VISIBLE)
        self.assertEqual(verdict["tier"], "deferred-to-visible")
        self.assertIs(verdict["certified"], False)
        self.assertEqual(verdict["hidden"]["open_mb"], 41.27)
        self.assertEqual(verdict["visible"]["open_mb"], 26.22)
        self.assertAlmostEqual(verdict["overhead"]["open_mb"], 15.05, places=2)
        self.assertAlmostEqual(verdict["overhead"]["closed_mb"], 16.67, places=2)
        self.assertAlmostEqual(verdict["overhead"]["baseline_mb"], 5.89, places=2)
        self.assertIn("target7 open_mb=41.27 ceiling=28.00", verdict["failures"])

    def test_without_a_same_build_visible_reference_the_offset_is_unknown(self):
        verdict = tier.describe_hidden_memory(HIDDEN)
        self.assertEqual(verdict["tier"], "deferred-to-visible")
        self.assertIsNone(verdict["visible"])
        self.assertIsNone(verdict["overhead"])
        self.assertEqual(verdict["hidden"]["close10_mb"], 40.39)


class CalibrationHiddenMemoryTest(unittest.TestCase):
    def test_record_reports_hidden_memory_as_deferred_never_as_a_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            run_dir = root / "run"
            fixture = ROOT / "tools/vsession/tests/test_calibration.py"
            sys.path.insert(0, str(fixture.parent))
            from test_calibration import evidence, fixture as make_fixture, write_record

            make_fixture(root)
            evidence(run_dir)
            (run_dir / "settings-hidden/gate.log").write_text(HIDDEN, encoding="utf-8")
            (run_dir / "settings-visible.log").write_text(VISIBLE, encoding="utf-8")
            written = write_record(str(root), run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            record = json.loads(next((root / "tools/vsession/calibration").glob("*.json")).read_text())
            memory = record["memory"]
            self.assertEqual(memory["certified_by"], "visible")
            self.assertEqual(memory["hidden"]["tier"], "deferred-to-visible")
            self.assertIs(memory["hidden"]["certified"], False)
            self.assertIn(
                "target7 open_mb=41.27 ceiling=28.00", memory["hidden"]["failures"]
            )
            self.assertAlmostEqual(memory["overhead"]["open_mb"], 15.05, places=2)
            self.assertIsNone(record["results"]["settings_hidden"]["memory_passed"])
            self.assertEqual(
                record["results"]["settings_hidden"]["memory_tier"], "deferred"
            )


if __name__ == "__main__":
    unittest.main()
