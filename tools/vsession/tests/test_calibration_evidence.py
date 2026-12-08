#!/usr/bin/env python3
"""Behavioural tests for the extracted calibration evidence block (FAST-135)."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-calibration-evidence.py"
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_calibration import evidence  # noqa: E402


def run(run_dir: Path, build=("a" * 64)):
    return subprocess.run(
        [sys.executable, str(SCRIPT), "--out", str(run_dir), "--build-id", build],
        capture_output=True,
        text=True,
        check=False,
    )


class CalibrationEvidenceTest(unittest.TestCase):
    def test_writes_the_block_without_reg154(self):
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            result = run(run_dir)
            self.assertEqual(result.returncode, 0, result.stderr)
            payload = json.loads((run_dir / "calibration-evidence.json").read_text())
            self.assertEqual(payload["schema"], 1)
            self.assertEqual(payload["build_id"], "a" * 64)
            self.assertEqual(payload["runs"], 10)
            self.assertTrue(all(payload["calibration"].values()))
            self.assertNotIn("reg154", payload)
            self.assertTrue(payload["settings"]["passed"])
            self.assertIn("CALIBRATION evidence", result.stdout)

    def test_ten_rounds_are_required(self):
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "run"
            evidence(run_dir, current_runs=9)
            result = run(run_dir)
            self.assertNotEqual(result.returncode, 0)
            payload = json.loads((run_dir / "calibration-evidence.json").read_text())
            self.assertFalse(payload["calibration"]["real_cursor"])

    def test_missing_hidden_chain_fails_the_step_checks(self):
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            (run_dir / "hidden-chain.json").unlink()
            result = run(run_dir)
            self.assertNotEqual(result.returncode, 0)
            payload = json.loads((run_dir / "calibration-evidence.json").read_text())
            self.assertFalse(payload["calibration"]["hover_gear"])
            self.assertFalse(payload["calibration"]["tab_esc"])

    def test_missing_real_summary_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            (run_dir / "real-current.txt").write_text("no summary\n")
            result = run(run_dir)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing REAL_SUMMARY", result.stderr)


if __name__ == "__main__":
    unittest.main()
