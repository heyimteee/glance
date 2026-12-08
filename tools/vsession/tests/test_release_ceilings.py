#!/usr/bin/env python3
"""The shell gate must read the same release.toml the product compiles in (ADR 0006)."""
import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/release_ceilings.py"


def helper():
    spec = importlib.util.spec_from_file_location("release_ceilings", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def run(*args):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        cwd=str(ROOT),
        check=False,
    )

# The user's exception for v1.3.5 alone (ADR 0006, #176); the standing limit is 28.0.
APPROVED_OPEN_MB = 29.0


class ReleaseCeilingsTest(unittest.TestCase):
    def test_committed_file_holds_the_user_approved_set(self):
        # ADR 0006, approval of 2026-12-06. A change needs the ADR amendment and a user decision.
        ceilings = helper().load(ROOT)
        self.assertEqual(ceilings["settings.memory.open_mb"], APPROVED_OPEN_MB)
        self.assertEqual(ceilings["settings.memory.closed_mb"], 24.4)
        self.assertEqual(ceilings["settings.memory.graphics_mb"], 0.0)
        self.assertEqual(ceilings["settings.latency.first_switch_ms"], 17)
        self.assertEqual(ceilings["settings.latency.first_switch_drops"], 1)
        self.assertEqual(ceilings["settings.latency.preview_ms"], 18)
        self.assertEqual(ceilings["settings.latency.preview_drops"], 3)
        self.assertEqual(ceilings["notch.memory.deep_dormant_mb"], 18.0)
        self.assertEqual(ceilings["notch.memory.warm_dormant_mb"], 22.0)
        self.assertEqual(ceilings["notch.memory.compact_mb"], 30.0)
        self.assertEqual(ceilings["notch.memory.expanded_mb"], 46.0)

    def test_values_come_from_the_file_not_a_default(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            text = (ROOT / "release.toml").read_text(encoding="utf-8")
            (root / "release.toml").write_text(
                text.replace("open_mb = 29.0", "open_mb = 30.5"), encoding="utf-8"
            )
            ceilings = helper().load(root)
            self.assertEqual(ceilings["settings.memory.open_mb"], 30.5)

    def test_missing_or_unexpected_keys_are_refused(self):
        module = helper()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            text = (ROOT / "release.toml").read_text(encoding="utf-8")
            (root / "release.toml").write_text(
                text.replace("preview_drops = 3\n", ""), encoding="utf-8"
            )
            with self.assertRaises(module.CeilingsError) as caught:
                module.load(root)
            self.assertIn("settings.latency.preview_drops", str(caught.exception))

            (root / "release.toml").write_text(
                text.replace("preview_drops = 3\n", "preview_drops = 3\npreview_boost = 9\n"),
                encoding="utf-8",
            )
            with self.assertRaises(module.CeilingsError) as caught:
                module.load(root)
            self.assertIn("preview_boost", str(caught.exception))

    def test_gate_stage_ceilings_use_the_approved_values(self):
        module = helper()
        expected = {
            "warm_dormant": 22.0,
            "deep_dormant": 18.0,
            "compact_music": 30.0,
            "compact_playing": 30.0,
            "expanded": 46.0,
            "settings_open": APPROVED_OPEN_MB,
            "settings_open_warm": APPROVED_OPEN_MB,
            "settings_closed": 24.4,
            "settings_closed_warm": 24.4,
            "post_churn_deep_dormant": 30.0,
        }
        for stage, ceiling in expected.items():
            self.assertEqual(module.stage_ceiling(stage, module.load(ROOT)), ceiling, stage)
        with self.assertRaises(module.CeilingsError):
            module.stage_ceiling("unknown_stage", module.load(ROOT))

    def test_digest_changes_when_a_ceiling_changes(self):
        module = helper()
        first = module.load(ROOT)
        self.assertEqual(module.digest(first), module.digest(dict(first)))
        changed = dict(first)
        changed["settings.memory.open_mb"] = APPROVED_OPEN_MB + 0.1
        self.assertNotEqual(module.digest(first), module.digest(changed))

    def test_cli_exposes_the_same_values_to_bash(self):
        output = run("--root", str(ROOT), "--get", "settings.memory.open_mb")
        self.assertEqual(output.returncode, 0, output.stderr)
        self.assertEqual(float(output.stdout.strip()), APPROVED_OPEN_MB)

        stage = run("--root", str(ROOT), "--stage-ceiling", "settings_closed")
        self.assertEqual(stage.returncode, 0, stage.stderr)
        self.assertEqual(float(stage.stdout.strip()), 24.4)

        whole = run("--root", str(ROOT), "--json")
        self.assertEqual(whole.returncode, 0, whole.stderr)
        payload = json.loads(whole.stdout)
        self.assertEqual(payload["settings.memory.graphics_mb"], 0.0)


if __name__ == "__main__":
    unittest.main()
