#!/usr/bin/env python3
"""`--final` verifies the bound calibration record; it never re-runs the away tier (REG-197).

The fixture is the same one the calibration tests use: real evidence files, compiled tool
binaries and a real record written by `vsession-calibration.py`.
"""
import copy
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_calibration import (  # noqa: E402
    ROOT,
    env_args,
    evidence,
    fixture,
    write_record,
)

SCRIPT = ROOT / "scripts/check-release.sh"
GATE = ROOT / "scripts/verify-release-gate.sh"


def gate(*args, env=None):
    # The argument/refusal checks must never enter the real gate, especially on macOS, where
    # `uname` would pass and a test could launch a hidden session or the away tier. A shim
    # `uname` keeps every such case at the platform refusal on both hosts.
    with tempfile.TemporaryDirectory() as shim:
        uname = Path(shim) / "uname"
        uname.write_text("#!/bin/sh\necho Linux\n", encoding="utf-8")
        uname.chmod(0o755)
        merged = dict(os.environ)
        merged.update(env or {})
        merged["PATH"] = f"{shim}:{merged.get('PATH', '')}"
        return subprocess.run(
            ["bash", str(GATE), *args],
            capture_output=True,
            text=True,
            cwd=str(ROOT),
            env=merged,
            check=False,
        )


def check(root, *extra, env=None):
    merged = dict(os.environ)
    merged.update(env or {})
    return subprocess.run(
        ["bash", str(SCRIPT), "--root", str(root), *env_args(), *extra],
        capture_output=True,
        text=True,
        cwd=str(ROOT),
        env=merged,
        check=False,
    )


def valid_record(root):
    fixture(root)
    run_dir = root / "run"
    evidence(run_dir)
    written = write_record(str(root), run_dir)
    assert written.returncode == 0, written.stderr
    return root


class FinalVerifiesRecordTest(unittest.TestCase):
    # REG-197: see docs/regressions.md
    def test_valid_record_is_verified_without_an_away_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = valid_record(Path(tmp))
            output = check(root)
            self.assertEqual(output.returncode, 0, output.stderr)
            self.assertIn("RELEASE RECORD VERIFIED", output.stdout)
            self.assertIn("away", output.stdout.lower())

    def test_gate_output_states_which_tier_certified_memory(self):
        # REG-T109-1: hidden memory is deferred; the visible record certifies it.
        with tempfile.TemporaryDirectory() as tmp:
            root = valid_record(Path(tmp))
            output = check(root)
            self.assertEqual(output.returncode, 0, output.stderr)
            self.assertIn("MEMORY certified=visible tier=visible", output.stdout)
            self.assertIn("hidden=deferred", output.stdout)
            self.assertIn("certified_hidden=false", output.stdout)

    def test_three_round_record_needs_the_explicit_switch_at_final(self):
        # #164: the default stays strictly 10 at --final; a 3-round record verifies
        # only when the switch is passed explicitly to check-release.sh.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture(root)
            run_dir = root / "run"
            evidence(run_dir, current_runs=3)
            written = write_record(str(root), run_dir, "--real-cursor-rounds", "3")
            self.assertEqual(written.returncode, 0, written.stderr)

            refused = check(root)
            self.assertEqual(refused.returncode, 65, refused.stderr)
            self.assertIn("requires 10", refused.stderr)

            switched = check(root, "--real-cursor-rounds", "3")
            self.assertEqual(switched.returncode, 0, switched.stderr)
            self.assertIn("RELEASE RECORD VERIFIED", switched.stdout)

            too_few = check(root, "--real-cursor-rounds", "2")
            self.assertEqual(too_few.returncode, 64, too_few.stderr)
            self.assertIn("--real-cursor-rounds", too_few.stderr)

    def test_away_bundle_refuses_fewer_than_three_rounds_before_starting(self):
        # The bundle refuses GLANCE_AWAY_RUNS < 3 before building or starting anything.
        for value in ("2", "abc"):
            merged = dict(os.environ)
            merged["GLANCE_AWAY_RUNS"] = value
            output = subprocess.run(
                ["sh", str(ROOT / "scripts/vsession-away-bundle.sh"),
                 "--user-approved-away", "test"],
                capture_output=True, text=True, cwd=str(ROOT), env=merged, check=False,
            )
            self.assertEqual(output.returncode, 64, value)
            self.assertIn("GLANCE_AWAY_RUNS", output.stderr)

    def test_verify_release_gate_refuses_real_cursor_rounds_below_three(self):
        # #164 final link: GLANCE_REAL_CURSOR_ROUNDS < 3 (or non-numeric) is refused
        # with exit 64 before the macOS stage, like the ceiling-override refusals.
        for value in ("2", "0", "abc"):
            output = gate(
                "--final", "--hidden", env={"GLANCE_REAL_CURSOR_ROUNDS": value}
            )
            self.assertEqual(output.returncode, 64, (value, output.stderr))
            self.assertIn("GLANCE_REAL_CURSOR_ROUNDS", output.stderr)

    def test_verify_release_gate_explicit_three_rounds_reaches_macos_refusal(self):
        # Explicit 3 passes the rounds refusal and reaches the platform stop on
        # Linux; the check-release.sh end-to-end verification of a 3-round record
        # is test_three_round_record_needs_the_explicit_switch_at_final above.
        output = gate(
            "--final", "--hidden", env={"GLANCE_REAL_CURSOR_ROUNDS": "3"}
        )
        self.assertEqual(output.returncode, 1, output.stderr)
        self.assertIn("must run on macOS", output.stderr)
        self.assertNotIn("GLANCE_REAL_CURSOR_ROUNDS", output.stderr)

    def test_verify_release_gate_forwards_real_cursor_rounds_to_check_release(self):
        # #164 final link: both check-release.sh call sites in --final forward the
        # rounds switch (default 10), so a 3-round record can verify at --final
        # only when GLANCE_REAL_CURSOR_ROUNDS=3 is set explicitly.
        script = GATE.read_text(encoding="utf-8")
        self.assertGreaterEqual(
            script.count('--real-cursor-rounds "${REAL_CURSOR_ROUNDS}"'), 2, script
        )
        self.assertIn('REAL_CURSOR_ROUNDS="${GLANCE_REAL_CURSOR_ROUNDS:-10}"', script)

    def test_missing_record_fails_with_a_clear_reason(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            output = check(Path(tmp))
            self.assertEqual(output.returncode, 65)
            self.assertIn("calibration required", output.stderr)
            self.assertIn("no record", output.stderr)

    def test_evidence_archive_root_does_not_move_the_calibration_record(self):
        # #142: generated evidence moves outside the checkout; the certification record stays
        # in tools/vsession/calibration so --final still finds it.
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory() as evidence:
            root = valid_record(Path(tmp))
            output = check(root, env={"GLANCE_EVIDENCE_ROOT": evidence})
            self.assertEqual(output.returncode, 0, output.stderr)
            self.assertIn("RELEASE RECORD VERIFIED", output.stdout)
            self.assertFalse(list(Path(evidence).iterdir()), "check must not write evidence")

    def test_changed_ceiling_invalidates_the_record(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = valid_record(Path(tmp))
            release = root / "release.toml"
            release.write_text(
                release.read_text(encoding="utf-8").replace(
                    "open_mb = 33.0", "open_mb = 34.0"
                ),
                encoding="utf-8",
            )
            output = check(root)
            self.assertEqual(output.returncode, 65)
            self.assertIn("ceilings changed", output.stderr)
            self.assertIn("settings.memory.open_mb", output.stderr)

    def test_environment_overrides_are_refused_in_final(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = valid_record(Path(tmp))
            for variable, value in (
                ("GLANCE_GATE_OPEN_MB", "29.0"),
                ("GLANCE_GATE_CLOSE_MB", "26.0"),
            ):
                output = check(root, env={variable: value})
                self.assertEqual(output.returncode, 64, output.stderr)
                self.assertIn(variable, output.stderr)
                self.assertIn("release.toml", output.stderr)

    def test_final_rejects_environment_ceiling_overrides(self):
        # REG-197: checked before the macOS stage, so the refusal is observable on Linux too.
        for variable in ("GLANCE_GATE_OPEN_MB", "GLANCE_GATE_CLOSE_MB"):
            output = gate("--final", "--hidden", env={variable: "99"})
            self.assertEqual(output.returncode, 64, output.stderr)
            self.assertIn(variable, output.stderr)
            self.assertIn("release.toml", output.stderr)

    def test_final_does_not_require_the_away_approval(self):
        # A valid record is the only away evidence a final run needs; the platform is the next
        # stop on Linux.
        output = gate("--final", "--hidden")
        self.assertEqual(output.returncode, 1, output.stderr)
        self.assertIn("must run on macOS", output.stderr)
        self.assertNotIn("requires --user-approved-away", output.stderr)

    def test_final_and_recalibrate_are_mutually_exclusive(self):
        output = gate("--final", "--recalibrate")
        self.assertEqual(output.returncode, 2, output.stderr)
        self.assertIn("mutually exclusive", output.stderr)

    def test_visible_only_requires_final(self):
        output = gate("--visible-only")
        self.assertEqual(output.returncode, 2, output.stderr)
        self.assertIn("only valid with --final", output.stderr)

    def test_visible_only_refuses_hidden_and_recalibrate(self):
        hidden = gate("--final", "--hidden", "--visible-only")
        self.assertEqual(hidden.returncode, 2, hidden.stderr)
        self.assertIn("--visible-only and --hidden", hidden.stderr)
        recalibrate = gate("--final", "--recalibrate", "--visible-only")
        self.assertEqual(recalibrate.returncode, 2, recalibrate.stderr)
        self.assertIn("mutually exclusive", recalibrate.stderr)

    def test_visible_only_requires_the_gate_binary(self):
        output = gate("--final", "--visible-only", "--user-approved-away", "token")
        self.assertEqual(output.returncode, 64, output.stderr)
        self.assertIn("GLANCE_GATE_BIN", output.stderr)

    def test_visible_only_reaches_the_macos_refusal_with_a_gate_binary(self):
        with tempfile.TemporaryDirectory() as tmp:
            gate_bin = Path(tmp) / "glance-gate"
            gate_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            gate_bin.chmod(0o755)
            output = gate(
                "--final", "--visible-only", "--user-approved-away", "token",
                env={"GLANCE_GATE_BIN": str(gate_bin)},
            )
        self.assertEqual(output.returncode, 1, output.stderr)
        self.assertIn("must run on macOS", output.stderr)

    def test_recalibrate_requires_explicit_away_approval(self):
        output = gate("--recalibrate")
        self.assertEqual(output.returncode, 64, output.stderr)
        self.assertIn("--user-approved-away", output.stderr)

    def test_recalibrate_is_the_away_path_and_needs_macos(self):
        output = gate("--recalibrate", "--user-approved-away", "token")
        self.assertEqual(output.returncode, 1, output.stderr)
        self.assertIn("must run on macOS", output.stderr)

    def test_missing_ceilings_file_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = valid_record(Path(tmp))
            (root / "release.toml").unlink()
            output = check(root)
            self.assertNotEqual(output.returncode, 0)
            self.assertIn("release.toml", output.stderr)


if __name__ == "__main__":
    unittest.main()
