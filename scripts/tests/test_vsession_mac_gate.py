#!/usr/bin/env python3
"""Linux fixture for `vsession-mac-gate.sh`: the three canary apps are required, never guessed.

The hidden gate compares the fixed app against three canaries that `tools/vsession/canaries/
identity.json` pins by bundle id and binary hash. A `$HOME/dev/glance-v13/...` fallback silently
compares whatever happens to sit in an old checkout, so the gate must refuse by name instead.
"""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / "scripts/vsession-mac-gate.sh"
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


if __name__ == "__main__":
    unittest.main()
