#!/usr/bin/env python3
"""Behavioural tests for the #170 work-budget CLI (scripts/vsession-work-budgets.py).

Fixtures use the real emitted line shapes (see the Rust suite in
crates/glance-gate/tests/work_budget.rs for source citations). One shipped #155 first
click emits two `settings.key` lines (stage=commit + stage=handover) but one actual
become-key transition; the counter counts actual transitions, so the dispatched
`key_transitions <= 1` passes shipped and fails the pre-#155 extra-transition fixture.
"""
import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-work-budgets.py"
spec = importlib.util.spec_from_file_location("vsession_work_budgets", SCRIPT)
assert spec and spec.loader
wb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wb)

SHIPPED_OPEN_GLANCE = """\
t=1767000000000 lvl=info code=settings.show active=false key=false panel=true keys=false
t=1767000000010 lvl=info code=settings.key stage=open active=false decision=keys_stay_with_user_app
"""
SHIPPED_OPEN_VP = """\
{"event":"focus_installed","pid":123,"seq":1,"ts":1.0}
{"event":"cmd_open","pid":123,"seq":2,"ts":1.1}
"""
PRE155_OPEN_GLANCE = """\
t=1767000000000 lvl=info code=settings.show active=false key=true panel=true keys=true
t=1767000000010 lvl=info code=settings.focus key_window=1
t=1767000000011 lvl=debug code=settings.level level=3
"""
PRE155_OPEN_VP = """\
{"event":"focus_installed","pid":123,"seq":1,"ts":1.0}
{"event":"focus_key","app_active":false,"nonactivating":true,"pid":123,"seq":2,"ts":1.1,"window":240412}
{"event":"activate_called","kind":"NSApp.activate","pid":123,"seq":3,"ts":1.2}
"""
SHIPPED_FIRST_CLICK_GLANCE = """\
t=1767000001000 lvl=info code=settings.key stage=commit generation=7
t=1767000001010 lvl=info code=settings.focus key_window=1
t=1767000001011 lvl=debug code=settings.level level=3
t=1767000001020 lvl=info code=settings.key stage=handover generation=7 active=false
"""
SHIPPED_FIRST_CLICK_VP = """\
{"event":"focus_installed","pid":123,"seq":1,"ts":2.0}
{"event":"focus_key","app_active":false,"nonactivating":true,"pid":123,"seq":2,"ts":2.1,"window":240412}
"""
PRE155_FIRST_CLICK_VP = """\
{"event":"focus_installed","pid":123,"seq":1,"ts":2.0}
{"event":"focus_key","app_active":false,"nonactivating":true,"pid":123,"seq":2,"ts":2.1,"window":240412}
{"event":"activate_called","kind":"NSApp.activate","pid":123,"seq":3,"ts":2.2}
{"event":"focus_key","app_active":false,"nonactivating":true,"pid":123,"seq":4,"ts":2.3,"window":240412}
"""
PRE155_FIRST_CLICK_GLANCE = """\
t=1767000001000 lvl=info code=settings.focus key_window=1
t=1767000001001 lvl=debug code=settings.level level=3
t=1767000001010 lvl=info code=settings.focus key_window=1
t=1767000001011 lvl=debug code=settings.level level=3
"""


def run_cli(glance=None, vp=None, evidence=None, budgets=()):
    with tempfile.TemporaryDirectory() as tmp:
        args = [sys.executable, str(SCRIPT)]
        if glance is not None:
            log = Path(tmp) / "Glance.log"
            log.write_text(glance, encoding="utf-8")
            args += ["--log", str(log)]
        if vp is not None:
            vp_path = Path(tmp) / "vp.jsonl"
            vp_path.write_text(vp, encoding="utf-8")
            args += ["--vp", str(vp_path)]
        if evidence is not None:
            ev = Path(tmp) / "evidence.txt"
            ev.write_text(evidence, encoding="utf-8")
            args += ["--evidence", str(ev)]
        for budget in budgets:
            args += ["--budget", budget]
        result = subprocess.run(args, capture_output=True, text=True, check=False)
        payload = json.loads(result.stdout) if result.stdout.strip() else {}
        return result.returncode, payload, result.stderr


class WorkBudgetsCliTest(unittest.TestCase):
    def test_shipped_open_inactive_passes(self):
        code, payload, stderr = run_cli(
            SHIPPED_OPEN_GLANCE, SHIPPED_OPEN_VP, budgets=("settings_open_inactive",)
        )
        self.assertEqual(code, 0, stderr)
        self.assertTrue(payload["passed"])
        self.assertEqual(payload["failing_budgets"], [])
        self.assertEqual(payload["counts"]["key_transitions"], 0)
        self.assertEqual(payload["counts"]["activation_requests"], 0)
        self.assertEqual(payload["enforced"]["key_transitions"], 0)

    def test_pre155_open_fails_settings_open_inactive(self):
        code, payload, stderr = run_cli(
            PRE155_OPEN_GLANCE, PRE155_OPEN_VP, budgets=("settings_open_inactive",)
        )
        self.assertEqual(code, 1, stderr)
        self.assertFalse(payload["passed"])
        self.assertEqual(payload["failing_budgets"], ["settings_open_inactive"])
        failures = payload["budgets"]["settings_open_inactive"]["failures"]
        counters = {failure["counter"] for failure in failures}
        self.assertIn("key_transitions", counters)
        self.assertIn("activation_requests", counters)
        self.assertNotIn("level_changes", counters)

    def test_shipped_first_click_passes_despite_two_settings_key_lines(self):
        self.assertEqual(
            SHIPPED_FIRST_CLICK_GLANCE.count("code=settings.key"), 2,
            "fixture premise: shipped emits commit + handover diagnostics",
        )
        code, payload, stderr = run_cli(
            SHIPPED_FIRST_CLICK_GLANCE, SHIPPED_FIRST_CLICK_VP,
            budgets=("settings_first_click",),
        )
        self.assertEqual(code, 0, stderr)
        self.assertTrue(payload["passed"])
        self.assertEqual(payload["counts"]["key_transitions"], 1)
        self.assertEqual(payload["counts"]["level_changes"], 1)

    def test_pre155_first_click_fails(self):
        code, payload, stderr = run_cli(
            PRE155_FIRST_CLICK_GLANCE, PRE155_FIRST_CLICK_VP,
            budgets=("settings_first_click",),
        )
        self.assertEqual(code, 1, stderr)
        self.assertEqual(payload["failing_budgets"], ["settings_first_click"])
        counters = {
            failure["counter"]
            for failure in payload["budgets"]["settings_first_click"]["failures"]
        }
        self.assertEqual(
            counters, {"key_transitions", "activation_requests", "level_changes"}
        )

    def test_idle_open_notch_zero_passes_and_one_present_fails(self):
        ok = ("GATE_COMPACT_PLAYING_EVIDENCE presents=0 wakes=0 seconds=3.00 "
              "idle_cpu_pct=0.5000 synth_bars=3 footprint_mb=12.34\n")
        code, payload, stderr = run_cli("", None, ok, budgets=("idle_open_notch",))
        self.assertEqual(code, 0, stderr)
        self.assertEqual(payload["counts"]["presents"], 0)
        self.assertEqual(payload["counts"]["wakeups"], 0)
        self.assertEqual(payload["counts"]["cpu_ms"], 15)

        bad = ok.replace("presents=0", "presents=1")
        code, payload, stderr = run_cli("", None, bad, budgets=("idle_open_notch",))
        self.assertEqual(code, 1, stderr)
        self.assertEqual(payload["failing_budgets"], ["idle_open_notch"])

    def test_idle_open_notch_without_evidence_fails_closed(self):
        code, payload, stderr = run_cli(
            SHIPPED_OPEN_GLANCE, SHIPPED_OPEN_VP, budgets=("idle_open_notch",)
        )
        self.assertEqual(code, 1, stderr)
        failures = payload["budgets"]["idle_open_notch"]["failures"]
        self.assertTrue(any(failure["missing_evidence"] for failure in failures))

    def test_huge_reported_only_counters_do_not_fail(self):
        evidence = ("GATE_COMPACT_PLAYING_EVIDENCE presents=0 wakes=0 seconds=3.00 "
                    "idle_cpu_pct=0.0 synth_bars=3 footprint_mb=1.0 "
                    "instructions=999999999 cpu_ms=88888\n")
        code, payload, stderr = run_cli("", None, evidence, budgets=("idle_open_notch",))
        self.assertEqual(code, 0, stderr)
        self.assertTrue(payload["passed"])
        self.assertEqual(payload["reported_only"]["instructions"], 999999999)
        self.assertEqual(payload["reported_only"]["cpu_ms"], 88888)
        self.assertIn(
            "instructions",
            payload["budgets"]["idle_open_notch"]["reported_only"],
        )

    def test_missing_log_file_is_refused(self):
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--log", "/nonexistent/Glance.log"],
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 64, result.stdout)
        self.assertIn("Glance.log", result.stderr)

    def test_unknown_budget_is_refused(self):
        code, payload, stderr = run_cli("", None, None, budgets=("nope",))
        self.assertEqual(code, 64)
        self.assertIn("nope", stderr)


class WorkBudgetsUnitTest(unittest.TestCase):
    def test_classify_stability_demotes_divergent_counters(self):
        idle = wb.InteractionCounts(
            key_transitions=0, presents=0, level_changes=1,
            activation_requests=0, wakeups=0, instructions=100, cpu_ms=10,
            has_present_evidence=True,
        )
        busy = wb.InteractionCounts(
            key_transitions=1, presents=1, level_changes=1,
            activation_requests=0, wakeups=2, instructions=300, cpu_ms=99,
            has_present_evidence=True,
        )
        report = wb.classify_stability(idle, busy)
        self.assertEqual(report["key_transitions"], "reported_only")
        self.assertEqual(report["presents"], "reported_only")
        self.assertEqual(report["wakeups"], "reported_only")
        self.assertEqual(report["level_changes"], "enforced")
        self.assertEqual(report["activation_requests"], "enforced")
        self.assertEqual(report["instructions"], "reported_only")
        self.assertEqual(report["cpu_ms"], "reported_only")

    def test_classify_stability_is_total_and_deterministic(self):
        empty = wb.InteractionCounts()
        huge = wb.InteractionCounts(
            key_transitions=2**64 - 1, presents=2**64 - 1,
            level_changes=2**64 - 1, activation_requests=2**64 - 1,
            wakeups=2**64 - 1, instructions=2**64 - 1, cpu_ms=2**64 - 1,
            has_present_evidence=True,
        )
        for counts in (empty, huge):
            first = wb.classify_stability(counts, counts)
            second = wb.classify_stability(counts, counts)
            self.assertEqual(first, second)
            self.assertEqual(set(first), set(wb.COUNTERS))
        # Reported-only stays reported-only even when idle == busy.
        same = wb.classify_stability(empty, empty)
        self.assertEqual(same["instructions"], "reported_only")
        self.assertEqual(same["cpu_ms"], "reported_only")
        self.assertEqual(same["presents"], "enforced")

    def test_unstable_instructions_jump_does_not_fail(self):
        idle = wb.InteractionCounts(instructions=100, has_present_evidence=True)
        busy = wb.InteractionCounts(instructions=300, has_present_evidence=True)
        report = wb.classify_stability(idle, busy)
        verdict = wb.evaluate_budget(busy, wb.budget_by_name("idle_open_notch"), report)
        self.assertTrue(verdict["passed"], verdict)
        self.assertIn("instructions", verdict["reported_only"])

    def test_builtin_budgets_match_the_dispatched_budgets(self):
        self.assertEqual(
            [budget["name"] for budget in wb.BUDGETS],
            ["settings_open_inactive", "settings_first_click",
             "idle_open_notch", "settings_close"],
        )
        self.assertEqual(
            wb.budget_by_name("settings_first_click")["limits"],
            {"key_transitions": 1, "activation_requests": 0, "level_changes": 1},
        )
        self.assertEqual(
            wb.budget_by_name("idle_open_notch")["limits"],
            {"presents": 0, "wakeups": 0},
        )


if __name__ == "__main__":
    unittest.main()
