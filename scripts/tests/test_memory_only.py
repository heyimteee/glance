#!/usr/bin/env python3
"""Linux fixture for `verify-release-gate.sh --functional --hidden --memory-only`.

The real script runs from a temporary root whose macOS-only commands are recording stubs. The
memory-only path skips exactly the mac-gate and the ten-run soak; every other call is unchanged.
"""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_visible_only as fixture


def normalized(record, temp):
    return [[arg.replace(str(temp), "@temp") for arg in command] for command in record]


def non_tier(record):
    return [
        command
        for command in record
        if not any(
            name in command[0]
            for name in ("vsession-mac-gate.sh", "vsession-soak.sh")
        )
    ]


class MemoryOnlyTest(unittest.TestCase):
    def test_memory_only_skips_exactly_the_hidden_gate_and_soak(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = fixture.run(
                Path(tmp), args=["--functional", "--hidden", "--memory-only"]
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("hidden gate and the ten-run soak are NOT run", result.stdout)
            self.assertIn("hidden tier was not run", result.stdout)
            self.assertFalse(
                any("vsession-mac-gate.sh" in command[0] for command in record), record
            )
            self.assertFalse(
                any("vsession-soak.sh" in command[0] for command in record), record
            )
            self.assertTrue(
                any(
                    "vsessionctl" in command[0] and "start" in command
                    for command in record
                ),
                record,
            )

    def test_the_other_modes_have_the_same_calls(self):
        with tempfile.TemporaryDirectory() as full_tmp, tempfile.TemporaryDirectory() as only_tmp:
            full_result, full_record, _ = fixture.run(
                Path(full_tmp), args=["--functional", "--hidden"]
            )
            only_result, only_record, _ = fixture.run(
                Path(only_tmp), args=["--functional", "--hidden", "--memory-only"]
            )
            self.assertEqual(full_result.returncode, 0, full_result.stderr)
            self.assertEqual(only_result.returncode, 0, only_result.stderr)
            self.assertTrue(
                any("vsession-mac-gate.sh" in command[0] for command in full_record)
            )
            self.assertTrue(
                any("vsession-soak.sh" in command[0] for command in full_record)
            )
            self.assertEqual(
                non_tier(normalized(full_record, full_tmp)),
                non_tier(normalized(only_record, only_tmp)),
            )

    def test_memory_only_is_refused_in_every_other_combination(self):
        for args in (
            ["--final", "--hidden", "--memory-only"],
            ["--functional", "--memory-only"],
            ["--functional", "--hidden", "--visible-only", "--memory-only"],
            ["--functional", "--hidden", "--recalibrate", "--memory-only"],
            ["--soak", "--hidden", "--memory-only"],
        ):
            with self.subTest(args=args), tempfile.TemporaryDirectory() as tmp:
                result, record, _ = fixture.run(Path(tmp), args=args)
                self.assertEqual(result.returncode, 2, (args, result.stderr))
                self.assertEqual(record, [], args)


if __name__ == "__main__":
    unittest.main()
