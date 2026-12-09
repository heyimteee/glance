#!/usr/bin/env python3
"""Linux fixture for `vsession-mac-gate.sh`: the three canary apps are required, never guessed.

The hidden gate compares the fixed app against three canaries that `tools/vsession/canaries/
identity.json` pins by bundle id and binary hash. A `$HOME/dev/glance-v13/...` fallback silently
compares whatever happens to sit in an old checkout, so the gate must refuse by name instead.
"""
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / "scripts/vsession-mac-gate.sh"
AWAY_BUNDLE = ROOT / "scripts/vsession-away-bundle.sh"
CANARIES = ("VSESSION_CANARY027", "VSESSION_PRE076", "VSESSION_CANARY_ACT")


class MacGateCanaryTest(unittest.TestCase):
    def run_gate(self, fixed, overrides):
        env = dict(os.environ)
        for name in CANARIES + ("GLANCE_SETTINGS_VISIBLE", "VSESSION_MATRIX_BIN"):
            env.pop(name, None)
        env.update(overrides)
        return subprocess.run(
            ["sh", str(GATE)],
            capture_output=True,
            text=True,
            cwd=str(ROOT),
            env=env,
            check=False,
        )

    def test_a_missing_canary_is_refused_by_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixed = Path(tmp) / "Glance Dev.app"
            fixed.mkdir()
            for name in CANARIES:
                with self.subTest(name=name):
                    overrides = {"VSESSION_FIXED": str(fixed)}
                    overrides.update(
                        {other: str(Path(tmp) / other) for other in CANARIES if other != name}
                    )
                    result = self.run_gate(str(fixed), overrides)
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn(f"{name} is required", result.stderr)

    def test_an_empty_canary_is_refused_by_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixed = Path(tmp) / "Glance Dev.app"
            fixed.mkdir()
            for name in CANARIES:
                with self.subTest(name=name):
                    overrides = {"VSESSION_FIXED": str(fixed)}
                    overrides.update(
                        {other: str(Path(tmp) / other) for other in CANARIES if other != name}
                    )
                    overrides[name] = ""
                    result = self.run_gate(str(fixed), overrides)
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn(f"{name} is required", result.stderr)


class AwayBundleCalibrationTest(unittest.TestCase):
    """The away bundle's inline calibration block must judge the rounds it ran.

    The block used to hardcode ``"real_cursor": True``; it must instead take the
    bundle's ``$RUNS`` (``GLANCE_AWAY_RUNS``, default 10, floor 3) as its third
    argument and require ``runs >= required_rounds``, recording the requirement
    under ``required_real_cursor_rounds`` -- the field the schema-6 calibration
    record writes and checks (`vsession-calibration.py`) and the field
    `vsession-calibration-evidence.py` writes.
    """

    def inline_block(self):
        text = AWAY_BUNDLE.read_text(encoding="utf-8")
        anchor = text.index('stamp "9/9 one-time calibration record"')
        start = text.index("<<'PY'", anchor) + len("<<'PY'")
        end = text.index("\nPY\n", start)
        invocation = text[anchor:start]
        self.assertIn(
            '"$OUT" "$BUILD_ID" "$RUNS"',
            invocation,
            "the inline block must receive $RUNS as argv[3]",
        )
        return text[start:end]

    def run_block(self, runs, required):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out / "settings-compare.json").write_text("{}\n", encoding="utf-8")
            checks = [
                {"id": name, "ok": True}
                for name in (
                    "gear_opens_settings",
                    "menu_opens_settings",
                    "tab_moves_focus",
                    "esc_closes_settings",
                    "sidebar_hover_changes",
                )
            ]
            chain = json.dumps({"scenarios": [{"checks": checks}]}, indent=2)
            (out / "hidden-chain.json").write_text(
                "chain log\n" + chain + "\n", encoding="utf-8"
            )
            (out / "real-current.txt").write_text(
                f"REAL_SUMMARY runs={runs} keeps={runs} takes={runs} click={runs} "
                f"row2={runs} row0={runs} front=Test tab={runs} esc={runs} "
                f"gear={runs} menu={runs}\n",
                encoding="utf-8",
            )
            (out / "real-reg154.txt").write_text(
                "REAL_SUMMARY runs=1 click=1 switch=1\n", encoding="utf-8"
            )
            block = out / "inline-block.py"
            block.write_text(self.inline_block(), encoding="utf-8")
            result = subprocess.run(
                ["python3", str(block), str(out), "build-id", str(required)],
                capture_output=True,
                text=True,
                check=False,
            )
            evidence = json.loads(
                (out / "calibration-evidence.json").read_text(encoding="utf-8")
            )
            return result, evidence

    def test_nine_runs_satisfy_a_three_round_requirement(self):
        result, evidence = self.run_block(runs=9, required=3)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(evidence["required_real_cursor_rounds"], 3)
        self.assertIs(evidence["calibration"]["real_cursor"], True)

    def test_two_runs_do_not_satisfy_a_three_round_requirement(self):
        result, evidence = self.run_block(runs=2, required=3)
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(evidence["required_real_cursor_rounds"], 3)
        self.assertIs(evidence["calibration"]["real_cursor"], False)


if __name__ == "__main__":
    unittest.main()
