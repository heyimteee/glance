#!/usr/bin/env python3
"""Behavioural tests for the visible oracle's point list, batch protocol and failure modes.

The fake `vsessionctl` speaks both the single-command and batch protocols and records every
move/route. The main 225 points are asserted by coordinate and order, not by reading the
script's source. The old script comparison is opt-in (`VSESSION_OLD_ORACLE=<path>`): the
committed suite never needs git history and stays fast.
"""

import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
ORACLE = Path(os.environ.get("GLANCE_ORACLE_SCRIPT",
                             ROOT / "scripts/vsession-visible-oracle.py"))
FAKE = Path(__file__).resolve().parent / "fake_vsessionctl.py"

XS = [0, 300, 500, 560, 680, 900, 1146, 1244, 1400, 1799]
HOVER_YS = [0, 1, 2, 4, 10, 24, 40, 80, 150, 210, 260]
SETTINGS_YS = [670, 672, 680, 720, 800, 860, 950, 1050, 1150, 1166]
SETTINGS_XS = [0, 100, 240, 500, 760, 1000, 1500, 1799]
RESIGNED_YS = [0, 2, 4, 20, 220, 600]
RESIGNED_XS = [0, 560, 900, 1244, 1799]

MAIN_HEAD = ([(x, 600, 1) for x in [900, 1000, 1100, 1200, 1300]]
             + [(900, 8, 20)]
             + [(x, y, 4) for y in HOVER_YS for x in XS])
MAIN_SETTINGS = [(x, y, 4) for y in SETTINGS_YS for x in SETTINGS_XS]
MAIN_RESIGNED = [(x, y, 4) for y in RESIGNED_YS for x in RESIGNED_XS]


def fake_setup(directory):
    home = Path(directory) / "home"
    bin_dir = Path(directory) / "bin"
    bin_dir.mkdir(parents=True)
    home.mkdir()
    ctl = bin_dir / "vsessionctl"
    shutil.copy(FAKE, ctl)
    ctl.chmod(0o755)
    (bin_dir / "vpointer.dylib").write_bytes(b"dylib")
    return home, ctl, Path(directory) / "log.txt"


def run_oracle(home, ctl, log, extra_env=None):
    env = dict(os.environ)
    env.update({"HOME": str(home), "VSESSION_CTL": str(ctl),
                "VSESSION_FIXED": "/tmp/Glance.app", "FAKE_LOG": str(log)})
    env.update(extra_env or {})
    result = subprocess.run([sys.executable, str(ORACLE), "--user-approved-away", "test"],
                            capture_output=True, text=True, timeout=240, env=env)
    return result


def moves(log):
    result = []
    for line in log.read_text().splitlines():
        fields = line.split()
        if fields and fields[0] == "MOVE":
            result.append((int(fields[1]), int(fields[2]), int(fields[3])))
    return result


class VisibleOracleTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="oracle-test-")
        self.home, self.ctl, self.log = fake_setup(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()

    def test_all_225_points_in_order_and_one_batch_process(self):
        result = run_oracle(self.home, self.ctl, self.log)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        output = result.stdout
        for line in ("ORACLE atomic checks=225 bad=0", "ORACLE collapsed checks=",
                     "ORACLE transition checks=", "ORACLE PASS"):
            self.assertIn(line, output)
        for phase, minimum in (("dormant", 5), ("hover", 30), ("settings", 20),
                               ("resigned", 20)):
            match = [line for line in output.splitlines()
                     if line.startswith(f"ORACLE phase={phase} ")]
            self.assertTrue(match, output)
            decisions = int(match[0].split("decisions=")[1].split()[0])
            self.assertGreaterEqual(decisions, minimum)
        recorded = moves(self.log)
        # The timer/transition pass adds moves after the 225 main moves; the main head and
        # tail are still exactly the old sweep's coordinates, in order.
        self.assertEqual(recorded[:len(MAIN_HEAD)], MAIN_HEAD)
        settings_start = recorded.index(MAIN_SETTINGS[0], len(MAIN_HEAD))
        self.assertEqual(recorded[settings_start:settings_start + len(MAIN_SETTINGS)],
                         MAIN_SETTINGS)
        resigned_start = settings_start + len(MAIN_SETTINGS)
        self.assertEqual(recorded[resigned_start:resigned_start + len(MAIN_RESIGNED)],
                         MAIN_RESIGNED)
        self.assertEqual(len(MAIN_HEAD) - 1 + len(MAIN_SETTINGS) + len(MAIN_RESIGNED), 225)
        self.assertNotIn("ORACLE FAIL", output + result.stderr)
        # Only start/stop are separate processes; every query used the one batch process.
        processes = [line.split()[2] for line in self.log.read_text().splitlines()
                     if line.startswith("PROC ")]
        self.assertEqual(processes.count("batch"), 1, processes)
        self.assertEqual(processes.count("start"), 1, processes)
        self.assertEqual(processes.count("stop"), 1, processes)
        for query in ("state", "stats", "route", "move", "cmd", "menu", "key"):
            self.assertNotIn(query, processes)

    def test_a_dead_batch_is_a_failure_not_fewer_points(self):
        result = run_oracle(self.home, self.ctl, self.log,
                            {"FAKE_BATCH_DIE_AFTER": "500"})
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("ORACLE PASS", result.stdout)
        self.assertRegex(result.stderr, r"batch process (ended|is not running)")

    def test_a_mismatch_fails_the_run(self):
        result = run_oracle(self.home, self.ctl, self.log,
                            {"FAKE_MISMATCH_AT": "1000,600"})
        self.assertEqual(result.returncode, 1)
        self.assertIn("ORACLE atomic checks=225 bad=1", result.stdout)
        self.assertIn("ORACLE FAIL: atomic WindowServer/model mismatches", result.stderr)

    def test_too_many_transients_fail_the_run(self):
        result = run_oracle(self.home, self.ctl, self.log,
                            {"FAKE_TRANSIENT_MODE": "alternate"})
        self.assertEqual(result.returncode, 1)
        self.assertIn("too many transients", result.stderr)

    def test_real_input_aborts_the_run(self):
        result = run_oracle(self.home, self.ctl, self.log,
                            {"FAKE_REAL_INPUT_AFTER_MOVES": "2"})
        self.assertEqual(result.returncode, 1)
        self.assertIn("ORACLE ABORT: real user input during visible run", result.stderr)

    @unittest.skipUnless(os.environ.get("VSESSION_OLD_ORACLE"),
                         "set VSESSION_OLD_ORACLE to the old script to compare it")
    def test_old_and_new_sweeps_cover_the_same_main_points(self):
        old_script = Path(os.environ["VSESSION_OLD_ORACLE"])
        # On macOS `ioreg` exists; elsewhere the caller must supply a wrapper that only
        # neutralises the idle read. The point list is what this test compares.
        old_log = Path(self.temp.name) / "old-log.txt"
        env = dict(os.environ)
        env.update({"HOME": str(self.home), "VSESSION_CTL": str(self.ctl),
                    "VSESSION_FIXED": "/tmp/Glance.app", "FAKE_LOG": str(old_log)})
        old = subprocess.run([sys.executable, str(old_script), "--user-approved-away", "test"],
                             capture_output=True, text=True, timeout=300, env=env)
        if old.returncode != 0:
            self.skipTest("the old script could not run in this environment: "
                          + old.stderr[-300:])
        new = run_oracle(self.home, self.ctl, self.log)
        self.assertEqual(new.returncode, 0)
        old_moves = moves(old_log)
        new_moves = moves(self.log)
        self.assertEqual(old_moves[:len(MAIN_HEAD)], new_moves[:len(MAIN_HEAD)])
        old_settings = old_moves.index(MAIN_SETTINGS[0], len(MAIN_HEAD))
        new_settings = new_moves.index(MAIN_SETTINGS[0], len(MAIN_HEAD))
        self.assertEqual(old_moves[old_settings:old_settings + len(MAIN_SETTINGS)],
                         MAIN_SETTINGS)
        self.assertEqual(new_moves[new_settings:new_settings + len(MAIN_SETTINGS)],
                         MAIN_SETTINGS)
        old_resigned = old_settings + len(MAIN_SETTINGS)
        new_resigned = new_settings + len(MAIN_SETTINGS)
        self.assertEqual(old_moves[old_resigned:old_resigned + len(MAIN_RESIGNED)],
                         MAIN_RESIGNED)
        self.assertEqual(new_moves[new_resigned:new_resigned + len(MAIN_RESIGNED)],
                         MAIN_RESIGNED)

        def routes(lines):
            return [line for line in lines if line.startswith("ROUTE ")]

        old_routes = routes(old_log.read_text().splitlines())
        new_routes = routes(self.log.read_text().splitlines())
        self.assertEqual(old_routes[:230], new_routes[:230])
        old_settings_route = old_routes.index("ROUTE 0 670", 230)
        new_settings_route = new_routes.index("ROUTE 0 670", 230)
        self.assertEqual(old_routes[old_settings_route:old_settings_route + 160],
                         new_routes[new_settings_route:new_settings_route + 160])
        old_resigned_route = old_routes.index("ROUTE 0 0",
                                              old_settings_route + 160)
        new_resigned_route = new_routes.index("ROUTE 0 0",
                                              new_settings_route + 160)
        self.assertEqual(old_routes[old_resigned_route:old_resigned_route + 60],
                         new_routes[new_resigned_route:new_resigned_route + 60])
        old_output = old.stdout
        new_output = new.stdout
        self.assertIn("ORACLE atomic checks=225", old_output)
        self.assertIn("ORACLE atomic checks=225", new_output)
        self.assertIn("ORACLE PASS", old_output)
        self.assertIn("ORACLE PASS", new_output)

    def test_hover_grid_waits_for_the_final_frame_and_075s_stable(self):
        # FAST-135 item 20: the old sweep waited the full 2.5 s before the hover grid. The
        # approved equivalent is the final 220 pt frame, unchanged for 0.75 s. The fake ctl
        # reports the expanded frame immediately, so the gap is the stability window.
        result = run_oracle(self.home, self.ctl, self.log)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        moves_with_time = []
        for line in self.log.read_text().splitlines():
            fields = line.split()
            if len(fields) >= 5 and fields[0] == "MOVE":
                moves_with_time.append(((int(fields[1]), int(fields[2])), float(fields[4])))
        reveal = next(
            index for index, (point, _stamp) in enumerate(moves_with_time)
            if point == (900, 8)
        )
        hover = next(
            index for index in range(reveal + 1, len(moves_with_time))
            if moves_with_time[index][0] == (0, 0)
        )
        gap = moves_with_time[hover][1] - moves_with_time[reveal][1]
        self.assertGreaterEqual(
            gap, 0.70, f"hover grid started {gap:.3f}s after the reveal move"
        )

    def test_the_two_oracle_samples_are_at_least_100ms_apart(self):
        # FAST-135 item 20: the old sweep's two samples were 100 ms apart; 20 ms could miss a
        # late routing change between them.
        spec = importlib.util.spec_from_file_location("vsession_visible_oracle_test", str(ORACLE))
        self.assertIsNotNone(spec)
        oracle = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(oracle)
        sleeps = []
        original_sample = oracle.atomic_sample
        original_sleep = oracle.time.sleep

        def sample(_batch, _x, _y):
            return (("same",), {"pid": 1, "wid": 1, "layer": 0,
                                "model": {"target": 1}})

        def sleep(seconds):
            sleeps.append(seconds)

        oracle.atomic_sample = sample
        oracle.time.sleep = sleep
        try:
            kind, _route = oracle.atomic_mismatch(object(), 1, 1, 1)
        finally:
            oracle.atomic_sample = original_sample
            oracle.time.sleep = original_sleep
        self.assertEqual(kind, "ok")
        self.assertTrue(sleeps)
        self.assertGreaterEqual(max(sleeps), 0.10)


if __name__ == "__main__":
    unittest.main()
