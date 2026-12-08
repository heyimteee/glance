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

# The user-approved ranges (ADR 0006, 2026-12-08, #176): the floor is the development goal,
# the maximum (floor + 5 MB) is what blocks a release.
APPROVED_OPEN_FLOOR_MB = 28.0
APPROVED_OPEN_MB = 33.0


class ReleaseCeilingsTest(unittest.TestCase):
    def test_committed_file_holds_the_user_approved_set(self):
        # ADR 0006, approval of 2026-12-06. A change needs the ADR amendment and a user decision.
        ceilings = helper().load(ROOT)
        self.assertEqual(ceilings["settings.memory.open_mb"], APPROVED_OPEN_MB)
        self.assertEqual(
            ceilings["settings.memory.open_floor_mb"], APPROVED_OPEN_FLOOR_MB
        )
        self.assertEqual(ceilings["settings.memory.closed_mb"], 29.4)
        self.assertEqual(ceilings["settings.memory.closed_floor_mb"], 24.4)
        self.assertEqual(ceilings["settings.memory.graphics_mb"], 0.0)
        self.assertEqual(ceilings["settings.latency.first_switch_ms"], 17)
        self.assertEqual(ceilings["settings.latency.first_switch_drops"], 1)
        self.assertEqual(ceilings["settings.latency.preview_ms"], 18)
        self.assertEqual(ceilings["settings.latency.preview_drops"], 3)
        self.assertEqual(ceilings["notch.memory.deep_dormant_mb"], 23.0)
        self.assertEqual(ceilings["notch.memory.deep_dormant_floor_mb"], 18.0)
        self.assertEqual(ceilings["notch.memory.warm_dormant_mb"], 27.0)
        self.assertEqual(ceilings["notch.memory.warm_dormant_floor_mb"], 22.0)
        self.assertEqual(ceilings["notch.memory.compact_mb"], 35.0)
        self.assertEqual(ceilings["notch.memory.compact_floor_mb"], 30.0)
        self.assertEqual(ceilings["notch.memory.expanded_mb"], 51.0)
        self.assertEqual(ceilings["notch.memory.expanded_floor_mb"], 46.0)
        self.assertEqual(ceilings["notch.memory.warmed_deep_dormant_mb"], 35.0)
        self.assertEqual(ceilings["notch.memory.warmed_deep_dormant_floor_mb"], 30.0)

    def test_values_come_from_the_file_not_a_default(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            text = (ROOT / "release.toml").read_text(encoding="utf-8")
            (root / "release.toml").write_text(
                text.replace("open_mb = 33.0", "open_mb = 34.0"), encoding="utf-8"
            )
            ceilings = helper().load(root)
            self.assertEqual(ceilings["settings.memory.open_mb"], 34.0)
            self.assertEqual(ceilings["settings.memory.open_floor_mb"], 28.0)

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

    def test_a_missing_or_inverted_floor_is_refused_by_name(self):
        module = helper()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            text = (ROOT / "release.toml").read_text(encoding="utf-8")
            (root / "release.toml").write_text(
                text.replace("open_floor_mb = 28.0\n", ""), encoding="utf-8"
            )
            with self.assertRaises(module.CeilingsError) as caught:
                module.load(root)
            self.assertIn("settings.memory.open_floor_mb", str(caught.exception))

            (root / "release.toml").write_text(
                text.replace("open_floor_mb = 28.0", "open_floor_mb = 34.0"),
                encoding="utf-8",
            )
            with self.assertRaises(module.CeilingsError) as caught:
                module.load(root)
            message = str(caught.exception)
            self.assertIn("settings.memory.open_floor_mb", message)
            self.assertIn("settings.memory.open_mb", message)

    def test_memory_range_classifies_floor_and_maximum(self):
        module = helper()
        self.assertEqual(module.classify(27.99, 28.0, 33.0), "within")
        self.assertEqual(module.classify(28.0, 28.0, 33.0), "within")
        self.assertEqual(module.classify(28.01, 28.0, 33.0), "above_floor")
        self.assertEqual(module.classify(33.0, 28.0, 33.0), "above_floor")
        self.assertEqual(module.classify(33.01, 28.0, 33.0), "over")
        ceilings = module.load(ROOT)
        self.assertEqual(
            module.memory_range(ceilings, "settings.memory.open_mb"), (28.0, 33.0)
        )
        self.assertEqual(
            module.memory_range(ceilings, "notch.memory.expanded_mb"), (46.0, 51.0)
        )

    def test_gate_stage_ceilings_use_the_approved_values(self):
        module = helper()
        expected = {
            "warm_dormant": 27.0,
            "deep_dormant": 23.0,
            "compact_music": 35.0,
            "compact_playing": 35.0,
            "expanded": 51.0,
            "settings_open": APPROVED_OPEN_MB,
            "settings_open_warm": APPROVED_OPEN_MB,
            "settings_closed": 29.4,
            "settings_closed_warm": 29.4,
            "post_churn_deep_dormant": 35.0,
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
        changed = dict(first)
        changed["settings.memory.open_floor_mb"] = APPROVED_OPEN_FLOOR_MB + 0.1
        self.assertNotEqual(module.digest(first), module.digest(changed))

    def test_cli_exposes_the_same_values_to_bash(self):
        output = run("--root", str(ROOT), "--get", "settings.memory.open_mb")
        self.assertEqual(output.returncode, 0, output.stderr)
        self.assertEqual(float(output.stdout.strip()), APPROVED_OPEN_MB)

        stage = run("--root", str(ROOT), "--stage-ceiling", "settings_closed")
        self.assertEqual(stage.returncode, 0, stage.stderr)
        self.assertEqual(float(stage.stdout.strip()), 29.4)

        floor = run("--root", str(ROOT), "--get", "settings.memory.open_floor_mb")
        self.assertEqual(floor.returncode, 0, floor.stderr)
        self.assertEqual(float(floor.stdout.strip()), APPROVED_OPEN_FLOOR_MB)

        whole = run("--root", str(ROOT), "--json")
        self.assertEqual(whole.returncode, 0, whole.stderr)
        payload = json.loads(whole.stdout)
        self.assertEqual(payload["settings.memory.graphics_mb"], 0.0)


if __name__ == "__main__":
    unittest.main()
