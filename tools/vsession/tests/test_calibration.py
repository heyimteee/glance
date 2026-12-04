#!/usr/bin/env python3
"""Headless tests for the one-time calibration record (stale build/hash -> required)."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-calibration.py"


def run(*args, cwd=None):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        cwd=str(cwd or ROOT),
        check=False,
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
            third = run("hash", "--root", tmp).stdout.strip()
            self.assertNotEqual(first, third)

    def test_valid_record_passes_and_stale_inputs_are_required(self):
        with tempfile.TemporaryDirectory() as tmp:
            build, tool = "26B131", "a" * 64
            written = run(
                "write", "--root", tmp, "--macos-build", build, "--tool-hash", tool
            )
            self.assertEqual(written.returncode, 0, written.stderr)
            path = Path(tmp) / "tools/vsession/calibration" / f"{build}-{tool[:16]}.json"
            self.assertTrue(path.is_file())
            record = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(record["macos_build"], build)
            self.assertEqual(record["tool_hash"], tool)

            ok = run("check", "--root", tmp, "--macos-build", build, "--tool-hash", tool)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertIn("calibration OK", ok.stdout)

            stale_build = run(
                "check", "--root", tmp, "--macos-build", "27A1", "--tool-hash", tool
            )
            self.assertEqual(stale_build.returncode, 1)
            self.assertIn("calibration required", stale_build.stderr)

            stale_tool = run(
                "check", "--root", tmp, "--macos-build", build, "--tool-hash", "b" * 64
            )
            self.assertEqual(stale_tool.returncode, 1)
            self.assertIn("calibration required", stale_tool.stderr)

            # A record at the new hash path but carrying the old hash is a hash mismatch.
            mismatch = Path(tmp) / "tools/vsession/calibration" / f"{build}-{'b' * 16}.json"
            mismatch.write_text(
                json.dumps(
                    {
                        "schema": 1,
                        "macos_build": build,
                        "tool_hash": tool,
                        "calibration": {
                            key: True
                            for key in (
                                "real_cursor",
                                "hover_gear",
                                "menu_settings",
                                "tab_esc",
                                "sidebar_hover",
                                "reg154",
                            )
                        },
                    }
                ),
                encoding="utf-8",
            )
            changed = run(
                "check", "--root", tmp, "--macos-build", build, "--tool-hash", "b" * 64
            )
            self.assertEqual(changed.returncode, 1)
            self.assertIn("tool hash changed", changed.stderr)

            path.unlink()
            missing = run("check", "--root", tmp, "--macos-build", build, "--tool-hash", tool)
            self.assertEqual(missing.returncode, 1)
            self.assertIn("no record", missing.stderr)

    def test_incomplete_or_malformed_record_is_required(self):
        with tempfile.TemporaryDirectory() as tmp:
            build, tool = "26B131", "c" * 64
            path = Path(tmp) / "tools/vsession/calibration" / f"{build}-{tool[:16]}.json"
            path.parent.mkdir(parents=True)
            path.write_text("{not json", encoding="utf-8")
            malformed = run("check", "--root", tmp, "--macos-build", build, "--tool-hash", tool)
            self.assertEqual(malformed.returncode, 1)
            self.assertIn("unreadable record", malformed.stderr)

            path.write_text(
                json.dumps(
                    {
                        "schema": 1,
                        "macos_build": build,
                        "tool_hash": tool,
                        "calibration": {"real_cursor": True},
                    }
                ),
                encoding="utf-8",
            )
            incomplete = run("check", "--root", tmp, "--macos-build", build, "--tool-hash", tool)
            self.assertEqual(incomplete.returncode, 1)
            self.assertIn("incomplete evidence", incomplete.stderr)


if __name__ == "__main__":
    unittest.main()
