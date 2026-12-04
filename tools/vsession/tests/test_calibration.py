#!/usr/bin/env python3
"""Behavioural tests for the one-time calibration record (evidence-bound, app-bound)."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-calibration.py"
COMMIT = "a" * 40
CODE = "b" * 64


def run(*args):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        cwd=str(ROOT),
        check=False,
    )


def evidence(run_dir: Path, reg154_click: int = 4):
    run_dir.mkdir(parents=True, exist_ok=True)
    (run_dir / "settings-hidden").mkdir(exist_ok=True)
    (run_dir / "real-current.txt").write_text(
        "REAL_SUMMARY runs=10 key=10 click=10 row2=10 row0=10 switch=10 tab=10 esc=10 "
        "gear=10 menu=10\n"
        "REAL restored cursor=1.0,2.0 cursor_now=1.0,2.0 user_windows_unchanged=true user_ok=true\n",
        encoding="utf-8",
    )
    (run_dir / "real-reg154.txt").write_text(
        f"REAL_SUMMARY runs=6 key=6 click={reg154_click}\n", encoding="utf-8"
    )
    (run_dir / "settings-visible.log").write_text(
        "GATE open_ms=20 first_frame_ms=30\nGATE memory_open_mb=27.00\n"
        "GATE close10_mb=24.00\nGATE PASS\n",
        encoding="utf-8",
    )
    (run_dir / "settings-hidden/gate.log").write_text(
        "GATE open_ms=22 first_frame_ms=34\nGATE memory_open_mb=42.00\n"
        "GATE fail=target7 open_mb=42.00 ceiling=28.00\nGATE PASS\n",
        encoding="utf-8",
    )
    (run_dir / "settings-hidden/load.log").write_text(
        "GATE_LOAD_SUMMARY samples=100 busy_samples=10 max_other_cpu_pct=4.00 "
        "mean_other_cpu_pct=2.00 max_load1=0.50 busy=false\n",
        encoding="utf-8",
    )
    (run_dir / "settings-hidden/summary.json").write_text(
        json.dumps({"passed": True, "load_flagged": False, "failures": []}),
        encoding="utf-8",
    )
    (run_dir / "settings-compare.json").write_text(
        json.dumps({"passed": True, "load_flagged": False, "failures": [], "rows": []}),
        encoding="utf-8",
    )
    checks = [
        {"id": "gear_opens_settings", "ok": True},
        {"id": "menu_opens_settings", "ok": True},
        {"id": "tab_moves_focus", "ok": True},
        {"id": "esc_closes_settings", "ok": True},
        {"id": "sidebar_hover_changes", "ok": True},
    ]
    (run_dir / "hidden-chain.json").write_text(
        json.dumps({"scenarios": [{"checks": checks}]}), encoding="utf-8"
    )


class CalibrationRecordTest(unittest.TestCase):
    def test_hash_is_stable_and_tracks_driver_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "tools/vsession/dylib/src"
            source.mkdir(parents=True)
            driver = source / "vp_route.c"
            driver.write_text("route-v1\n", encoding="utf-8")
            (root / "scripts").mkdir()
            (root / "scripts/real_input_gate.swift").write_text("driver-v1\n", encoding="utf-8")
            first = run("hash", "--root", tmp).stdout.strip()
            second = run("hash", "--root", tmp).stdout.strip()
            self.assertEqual(first, second)
            self.assertEqual(len(first), 64)
            driver.write_text("route-v2\n", encoding="utf-8")
            self.assertNotEqual(first, run("hash", "--root", tmp).stdout.strip())

    def test_write_requires_this_runs_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            refused = run(
                "write",
                "--root", tmp,
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", COMMIT,
                "--app-code-sha256", CODE,
            )
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("run-dir", refused.stderr)

    def test_valid_record_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = run(
                "write",
                "--root", tmp,
                "--run-dir", str(run_dir),
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", COMMIT,
                "--app-code-sha256", CODE,
            )
            self.assertEqual(written.returncode, 0, written.stderr)
            ok = run(
                "check",
                "--root", tmp,
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", COMMIT,
                "--app-code-sha256", CODE,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertIn("calibration OK", ok.stdout)
            for extra in (
                ("--macos-build", "27A1", "--tool-hash", "a" * 64),
                ("--macos-build", "26B131", "--tool-hash", "c" * 64),
            ):
                stale = run("check", "--root", tmp, *extra)
                self.assertEqual(stale.returncode, 1)
                self.assertIn("calibration required", stale.stderr)

    def test_tampered_evidence_and_stale_app_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = run(
                "write",
                "--root", tmp,
                "--run-dir", str(run_dir),
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", COMMIT,
                "--app-code-sha256", CODE,
            )
            self.assertEqual(written.returncode, 0, written.stderr)
            stored = Path(tmp) / "tools/vsession/calibration" / f"26B131-{'a' * 16}.d"
            (stored / "real-current.txt").write_text("tampered\n", encoding="utf-8")
            tampered = run(
                "check",
                "--root", tmp,
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", COMMIT,
                "--app-code-sha256", CODE,
            )
            self.assertNotEqual(tampered.returncode, 0)
            self.assertIn("tampered", tampered.stderr)

            no_tamper = Path(tmp) / "run2"
            evidence(no_tamper)
            run(
                "write",
                "--root", tmp,
                "--run-dir", str(no_tamper),
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", COMMIT,
                "--app-code-sha256", CODE,
            )
            stale_app = run(
                "check",
                "--root", tmp,
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", "c" * 40,
                "--app-code-sha256", CODE,
            )
            self.assertNotEqual(stale_app.returncode, 0)
            self.assertIn("app commit changed", stale_app.stderr)
            stale_code = run(
                "check",
                "--root", tmp,
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", COMMIT,
                "--app-code-sha256", "d" * 64,
            )
            self.assertNotEqual(stale_code.returncode, 0)
            self.assertIn("executable code hash changed", stale_code.stderr)

    def test_failed_result_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "run"
            evidence(run_dir, reg154_click=6)
            refused = run(
                "write",
                "--root", tmp,
                "--run-dir", str(run_dir),
                "--macos-build", "26B131",
                "--tool-hash", "a" * 64,
                "--app-commit", COMMIT,
                "--app-code-sha256", CODE,
            )
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("failed evidence", refused.stderr)


if __name__ == "__main__":
    unittest.main()
