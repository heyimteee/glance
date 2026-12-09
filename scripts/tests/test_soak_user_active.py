#!/usr/bin/env python3
"""Linux fixtures for the user-active soak rule.

The real soak script runs from a temporary root whose macOS-only PlistBuddy is a stub. The
scenario binary is a stub that emits typed checks, so the test can prove the classification and
the retry count without a Mac.
"""
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
GOOD = {
    "ok": True,
    "scenario": "soak-good",
    "pass": 1,
    "fail": 0,
    "checks": [{"id": "ok", "ok": True}],
}
USER = {
    "ok": False,
    "scenario": "soak-user",
    "pass": 0,
    "fail": 1,
    "checks": [
        {
            "id": "real_cursor_unchanged",
            "ok": False,
            "detail": {"attribution": "user", "user_input_source": "detector"},
        }
    ],
}
DYLD_USER = {
    "ok": False,
    "scenario": "soak-dylib",
    "pass": 0,
    "fail": 1,
    "checks": [
        {
            "id": "real_cursor_unchanged",
            "ok": False,
            "detail": {"attribution": "user", "user_input_source": "dylib"},
        }
    ],
}
HARNESS = {
    "ok": False,
    "scenario": "soak-harness",
    "pass": 0,
    "fail": 1,
    "checks": [
        {
            "id": "real_cursor_unchanged",
            "ok": False,
            "detail": {
                "attribution": "harness",
                "user_input_source": "detector",
                "real_events": 1,
            },
        }
    ],
}
# The detector saw foreign events, but the scenario attributed the move to a harness post (an
# untagged event from our own process). The user may also have moved; the harness move wins.
HARNESS_WITH_USER = {
    "ok": False,
    "scenario": "soak-harness-user",
    "pass": 1,
    "fail": 1,
    "checks": [
        {
            "id": "real_cursor_unchanged",
            "ok": False,
            "detail": {
                "attribution": "harness",
                "user_input_source": "detector",
                "real_events": 3,
            },
        },
        {
            "id": "user_activity_attributed",
            "ok": True,
            "detail": {"kind": "real_cursor", "real_events": 3},
        },
    ],
}
PRODUCT = {
    "ok": False,
    "scenario": "soak-product",
    "pass": 0,
    "fail": 2,
    "checks": [
        {
            "id": "real_cursor_unchanged",
            "ok": False,
            "detail": {"attribution": "user", "user_input_source": "detector"},
        },
        {"id": "product_check", "ok": False, "detail": {}},
    ],
}
UNATTRIBUTED = {
    "ok": False,
    "scenario": "soak-unattributed",
    "pass": 0,
    "fail": 1,
    "checks": [{"id": "some_check", "ok": True, "detail": {}}],
}


class SoakUserActiveTest(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp(prefix="glance-soak-user-"))
        self.root = self.temp / "repo"
        (self.root / "scripts").mkdir(parents=True)
        shutil.copy(REPO / "scripts/evidence-archive.sh", self.root / "scripts")
        plist = self.temp / "PlistBuddy"
        plist.write_text("#!/bin/sh\nprintf 'com.heyimteee.glance.dev\\n'\n")
        plist.chmod(0o755)
        text = (REPO / "scripts/vsession-soak.sh").read_text()
        text = text.replace("/usr/libexec/PlistBuddy", str(plist))
        (self.root / "scripts/vsession-soak.sh").write_text(text)
        (self.root / "scripts/vsession-soak.sh").chmod(0o755)
        self.app = self.temp / "Glance.app"
        (self.app / "Contents").mkdir(parents=True)
        (self.app / "Contents/Info.plist").write_text("")
        self.home = self.temp / "home"
        (self.home / "Library/Caches/glance-vsession").mkdir(parents=True)
        self.ctl = self.temp / "ctl"
        self.ctl.write_text(
            "#!/bin/sh\n"
            "if [ \"${1:-}\" = focus ]; then\n"
            "  printf '{\"front\":\"Fake\",\"front_pid\":1,\"front_bundle\":\"com.example.fake\"}\\n'\n"
            "fi\n"
            "exit 0\n"
        )
        self.ctl.chmod(0o755)
        self.state = self.temp / "state.json"
        self.calls_file = self.temp / "calls"
        self.argv_file = self.temp / "argv.jsonl"
        self.scenario = self.temp / "scenario"
        self.scenario.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "with open(os.environ['SOAK_ARGV'], 'a') as fh:\n"
            "    fh.write(json.dumps(sys.argv[1:]) + '\\n')\n"
            "state = json.loads(pathlib.Path(os.environ['SOAK_STATE']).read_text())\n"
            "calls = pathlib.Path(os.environ['SOAK_CALLS'])\n"
            "index = int(calls.read_text()) if calls.exists() else 0\n"
            "calls.write_text(str(index + 1))\n"
            "entry = state[min(index, len(state) - 1)]\n"
            "print(json.dumps(entry['output'], indent=2))\n"
            "sys.exit(entry.get('exit', 0))\n"
        )
        self.scenario.chmod(0o755)
        self.out = self.temp / "out"
        self.watch = self.temp / "watch.jsonl"
        self.watch.write_text("")

    def tearDown(self):
        shutil.rmtree(self.temp, ignore_errors=True)

    def run_soak(self, runs, steps, detector=True, max_invalid=None, mode="chained"):
        state = []
        for step in steps:
            if isinstance(step, tuple):
                output, exit_code = step
            else:
                output, exit_code = step, 0 if step is GOOD else 1
            state.append({"output": output, "exit": exit_code})
        self.state.write_text(json.dumps(state))
        env = dict(os.environ)
        env.update(
            HOME=str(self.home),
            VSESSION_CTL=str(self.ctl),
            VSESSION_SCENARIO=str(self.scenario),
            VSESSION_SOAK_MODE=mode,
            VSESSION_SOAK_OUT=str(self.out),
            VSESSION_FIXED=str(self.app),
            SOAK_STATE=str(self.state),
            SOAK_CALLS=str(self.calls_file),
            SOAK_ARGV=str(self.argv_file),
        )
        if max_invalid is not None:
            env["VSESSION_SOAK_MAX_INVALID"] = str(max_invalid)
        else:
            env.pop("VSESSION_SOAK_MAX_INVALID", None)
        env.pop("GLANCE_USER_INPUT_WATCH", None)
        if detector:
            env["GLANCE_USER_INPUT_WATCH"] = str(self.watch)
        return subprocess.run(
            ["sh", str(self.root / "scripts/vsession-soak.sh"), str(runs)],
            env=env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )

    def calls_count(self):
        return int(self.calls_file.read_text()) if self.calls_file.exists() else 0

    def test_a_disturbed_run_is_recorded_and_ten_valid_runs_pass(self):
        result = self.run_soak(10, [USER] + [GOOD] * 10)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("runs=10", result.stdout)
        self.assertIn("invalid_user_runs=1", result.stdout)
        self.assertTrue((self.out / "1-chain.txt").is_file())
        self.assertEqual(self.calls_count(), 11)

    def test_two_invalid_runs_are_replaced_and_ten_valid_runs_pass(self):
        result = self.run_soak(10, [USER, USER] + [GOOD] * 10)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("runs=10", result.stdout)
        self.assertIn("invalid_user_runs=2", result.stdout)
        invalid = (self.out / "invalid-runs.txt").read_text().splitlines()
        self.assertEqual(len(invalid), 2)
        self.assertEqual(self.calls_count(), 12)

    def test_three_invalid_runs_abort_with_environment(self):
        result = self.run_soak(10, [USER] * 11)
        self.assertEqual(result.returncode, 75, result.stdout)
        self.assertIn("leave the mouse alone", result.stdout)
        self.assertEqual(self.calls_count(), 3)
        invalid = (self.out / "invalid-runs.txt").read_text().splitlines()
        self.assertEqual(len(invalid), 3)

    def test_a_disturbed_run_with_a_product_failure_fails_at_once(self):
        result = self.run_soak(10, [PRODUCT] + [GOOD] * 10)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(self.calls_count(), 1)
        self.assertNotIn("invalid_user_runs=1", result.stdout)

    def test_without_the_detector_a_user_failure_is_strict(self):
        result = self.run_soak(10, [USER] + [GOOD] * 10, detector=False)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(self.calls_count(), 1)
        self.assertNotIn("invalid_user_runs=1", result.stdout)

    def test_a_user_failure_attributed_by_the_dylib_is_strict(self):
        # HIDIdleTime is reset by our own synthetic events; it is not positive proof of hardware
        # input, so only the listen-only detector may excuse a failure.
        result = self.run_soak(10, [DYLD_USER] + [GOOD] * 10)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(self.calls_count(), 1)
        self.assertNotIn("invalid_user_runs=1", result.stdout)

    def test_an_invalid_run_with_a_crash_exit_is_strict(self):
        result = self.run_soak(10, [(USER, 139)] + [GOOD] * 10)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(self.calls_count(), 1)
        self.assertNotIn("invalid_user_runs=1", result.stdout)

    def test_a_run_with_fail_but_no_failed_check_is_strict(self):
        # A typed run that reports a failure but cannot name it must never count as valid (and
        # must never let the summary print flake_runs=0).
        result = self.run_soak(10, [(UNATTRIBUTED, 0)] + [GOOD] * 10)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(self.calls_count(), 1)

    def test_alternate_mode_keeps_both_matrix_and_chained_runs(self):
        result = self.run_soak(4, [GOOD] * 16, mode="alternate")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("chained=2", result.stdout)
        self.assertIn("fresh_matrices=2", result.stdout)
        # Two chained runs (one session each) plus two fresh matrices (four sessions each).
        self.assertEqual(self.calls_count(), 10)

    def test_a_synthetic_move_without_user_input_fails_at_once(self):
        result = self.run_soak(10, [HARNESS] + [GOOD] * 10)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(self.calls_count(), 1)
        self.assertNotIn("invalid_user_runs=1", result.stdout)

    def test_a_synthetic_move_with_user_input_also_fails_at_once(self):
        result = self.run_soak(10, [HARNESS_WITH_USER] + [GOOD] * 10)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(self.calls_count(), 1)
        self.assertNotIn("invalid_user_runs=1", result.stdout)

    def test_soak_runs_with_no_settings_qa_and_no_activation_debug(self):
        # #175: both chained and fresh soak runs must exercise the shipped focus path.
        result = self.run_soak(2, [GOOD] * 5, mode="alternate")
        self.assertEqual(result.returncode, 0, result.stdout)
        invocations = [json.loads(line) for line in self.argv_file.read_text().splitlines()]
        self.assertEqual(len(invocations), 5)
        for argv in invocations:
            self.assertIn("--no-settings-qa", argv)
            self.assertNotIn("--activation-debug", argv)


if __name__ == "__main__":
    unittest.main()
