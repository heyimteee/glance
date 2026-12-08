#!/usr/bin/env python3
"""Behavioural tests: sustained load makes timing inconclusive, never a pass."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-gate-classify.py"


def run(gate, load, *extra):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        gate_path = root / "gate.log"
        load_path = root / "load.log"
        out = root / "summary.json"
        gate_path.write_text(gate, encoding="utf-8")
        load_path.write_text(load, encoding="utf-8")
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--gate", str(gate_path), "--load", str(load_path),
             "--out", str(out), *extra],
            capture_output=True, text=True, check=False,
        )
        payload = json.loads(out.read_text()) if out.is_file() else {}
        return result, payload


def load(samples=100, busy=60):
    return (
        f"GATE_LOAD_SUMMARY samples={samples} busy_samples={busy} "
        "max_other_cpu_pct=210.00 mean_other_cpu_pct=100.00 max_load1=4.00 busy=true\n"
    )


class LoadClassifyTest(unittest.TestCase):
    def test_quiet_pass(self):
        result, _ = run("GATE PASS\nGATE done\n", load(busy=5))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("PASS", result.stdout)

    def test_sustained_load_is_inconclusive_even_without_failures(self):
        result, out = run("GATE PASS\nGATE done\n", load())
        self.assertEqual(result.returncode, 75)
        self.assertIn("INCONCLUSIVE", result.stdout)
        self.assertFalse(out["passed"])

    def test_memory_failure_is_deferred_not_failed_even_under_load(self):
        # REG-T109-1: the hidden tier measures memory; only the visible tier certifies it. Under
        # sustained load the timing is still inconclusive, but memory is never the failure.
        gate = "GATE fail=target7 open_mb=42.00 ceiling=28.00\nGATE done\n"
        result, out = run(gate, load())
        self.assertEqual(result.returncode, 75, result.stdout)
        self.assertIn("memory_deferred=1", result.stdout)
        self.assertFalse(out["passed"])
        self.assertTrue(out["inconclusive"])
        self.assertEqual(out["memory_deferred"], ["target7 open_mb=42.00 ceiling=28.00"])
        self.assertEqual(out["contract_failures"], [])

    def test_memory_only_failure_does_not_fail_the_hidden_contract_on_a_quiet_host(self):
        gate = "GATE fail=target7 open_mb=42.00 ceiling=28.00\nGATE done\n"
        result, out = run(gate, load(busy=5))
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertTrue(out["passed"])
        self.assertFalse(out["gate_pass"], "the product raw log had no GATE PASS")

    def test_an_unknown_failure_is_still_a_failure(self):
        gate = "GATE fail=target7 release.toml is missing the ceiling\nGATE done\n"
        result, _ = run(gate, load(busy=5))
        self.assertEqual(result.returncode, 1)
        self.assertIn("GATE_CLASSIFY FAIL", result.stdout)

    def test_structural_failure_is_never_load_classified(self):
        gate = "GATE fail=target8 layout=open band_height=0\nGATE done\n"
        result, _ = run(gate, load())
        self.assertEqual(result.returncode, 1)

    def test_settings_invariant_failure_is_structural(self):
        gate = "GATE fail=target9 step=reopen-2 violations=scroll-frame\nGATE done\n"
        result, out = run(gate, load())
        self.assertEqual(result.returncode, 1)
        self.assertTrue(
            any(item.startswith("target9 ") for item in out["structural_failures"])
        )

    def test_valid_relative_ab_certifies_timing_under_load(self):
        gate = "GATE fail=target2 tab=1 visible_ms=20 ceiling=17\nGATE done\n"
        with tempfile.TemporaryDirectory() as tmp:
            ab = Path(tmp) / "ab.json"
            ab.write_text(
                json.dumps(
                    {
                        "method": "relative-ab",
                        "passed": True,
                        "interleaved": ["a", "b", "c"],
                        "ci": [0.98, 1.02],
                        "winner": "b",
                    }
                ),
                encoding="utf-8",
            )
            result, _ = run(gate, load(), "--ab-evidence", str(ab))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("ab_certified=true", result.stdout)

    def test_handover_order_and_notch_presents_are_structural_even_under_load(self):
        # Load-independent target2 invariants (commit-before-key ordering and zero notch presents
        # on first click) must never be classified as timing or excused by sustained load / A/B.
        with tempfile.TemporaryDirectory() as tmp:
            ab = Path(tmp) / "ab.json"
            ab.write_text(
                json.dumps(
                    {
                        "method": "relative-ab",
                        "passed": True,
                        "interleaved": ["a", "b", "c"],
                        "ci": [0.98, 1.02],
                        "winner": "b",
                    }
                ),
                encoding="utf-8",
            )
            for failure in (
                "target2 handover_order commit=Some(20) key=Some(10)",
                "target2 notch_presents before=1 after=2",
            ):
                gate = f"GATE fail={failure}\nGATE done\n"
                result, out = run(gate, load(), "--ab-evidence", str(ab))
                self.assertEqual(result.returncode, 1, failure)
                self.assertIn(failure, out["structural_failures"], failure)
                self.assertEqual(out["timing_failures"], [], failure)


if __name__ == "__main__":
    unittest.main()
