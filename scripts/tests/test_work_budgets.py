#!/usr/bin/env python3
"""Linux tests for the open-phase window in vsession-work-budgets.py.

Mirrors the Rust fixtures in crates/glance-gate/tests/work_budget.rs:
whole-log counts are identical on the 914edea-style open (focus_key
right after the gear click) and the shipped open (focus_key only
after the body click), with a harness activation before the gear on
both. The phase window (first gear button_down to the first later
button_down at a different point) must separate them, and a missing
gear button_down must refuse rather than pass by default.
"""
import importlib.util
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]


def load_module():
    path = REPO / "scripts" / "vsession-work-budgets.py"
    spec = importlib.util.spec_from_file_location("vsession_work_budgets", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


wb = load_module()

GLANCE = (
    "t=978307301200 lvl=info code=settings.focus key_window=1\n"
    "t=978307301300 lvl=debug code=settings.level level=3\n"
)

VP_914 = (
    '{"event":"focus_installed","pid":123,"seq":1,"ts":100.0}\n'
    '{"event":"activate_called","kind":"NSApp.activate","pid":123,"seq":18,"ts":100.5}\n'
    '{"event":"button_down","pid":123,"seq":156,"ts":101.0,"x":1146.0,"y":956.0}\n'
    '{"event":"button_down","pid":123,"seq":157,"ts":101.01,"x":1146.0,"y":956.0}\n'
    '{"event":"focus_key","app_active":false,"nonactivating":true,"pid":123,"seq":164,"ts":101.2,"window":240412}\n'
    '{"event":"button_down","pid":123,"seq":191,"ts":102.0,"x":700.0,"y":600.0}\n'
    '{"event":"button_down","pid":123,"seq":192,"ts":102.01,"x":700.0,"y":600.0}\n'
)

VP_FIXED = (
    '{"event":"focus_installed","pid":123,"seq":1,"ts":100.0}\n'
    '{"event":"activate_called","kind":"NSApp.activate","pid":123,"seq":18,"ts":100.5}\n'
    '{"event":"button_down","pid":123,"seq":156,"ts":101.0,"x":1146.0,"y":956.0}\n'
    '{"event":"button_down","pid":123,"seq":157,"ts":101.01,"x":1146.0,"y":956.0}\n'
    '{"event":"button_down","pid":123,"seq":191,"ts":102.0,"x":700.0,"y":600.0}\n'
    '{"event":"button_down","pid":123,"seq":192,"ts":102.01,"x":700.0,"y":600.0}\n'
    '{"event":"focus_key","app_active":false,"nonactivating":true,"pid":123,"seq":195,"ts":102.2,"window":240412}\n'
)


class OpenPhaseTest(unittest.TestCase):
    def test_whole_log_counts_are_identical(self):
        for vp in (VP_914, VP_FIXED):
            counts = wb.parse_counts(GLANCE, vp)
            self.assertEqual(counts.key_transitions, 1)
            self.assertEqual(counts.activation_requests, 1)

    def test_914_phase_fails_open_inactive(self):
        counts = wb.parse_counts_open_phase(GLANCE, VP_914)
        self.assertIsNotNone(counts)
        self.assertEqual(counts.key_transitions, 1)
        # Pre-gear harness activation (seq 18) must not count.
        self.assertEqual(counts.activation_requests, 0)
        self.assertEqual(counts.level_changes, 1)
        verdict = wb.evaluate_budget(counts, wb.budget_by_name("settings_open_inactive"))
        self.assertFalse(verdict["passed"])
        failed = {f["counter"] for f in verdict["failures"]}
        self.assertIn("key_transitions", failed)

    def test_fixed_phase_passes_open_inactive(self):
        counts = wb.parse_counts_open_phase(GLANCE, VP_FIXED)
        self.assertIsNotNone(counts)
        self.assertEqual(counts.key_transitions, 0)
        self.assertEqual(counts.activation_requests, 0)
        verdict = wb.evaluate_budget(counts, wb.budget_by_name("settings_open_inactive"))
        self.assertTrue(verdict["passed"], verdict)

    def test_phase_undefined_without_gear_button_down(self):
        self.assertIsNone(wb.parse_counts_open_phase(GLANCE, None))
        quiet = '{"event":"focus_installed","pid":123,"seq":1,"ts":1.0}\n'
        self.assertIsNone(wb.parse_counts_open_phase(GLANCE, quiet))


if __name__ == "__main__":
    unittest.main()
