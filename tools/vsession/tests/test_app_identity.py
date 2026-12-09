#!/usr/bin/env python3
"""Headless tests for the dev/production app identity proof."""
import json
import plistlib
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-app-identity.py"


def bundle(root: Path, name: str, bundle_id: str, executable: bytes, version="1.3.3"):
    app = root / f"{name}.app"
    (app / "Contents/MacOS").mkdir(parents=True)
    plist = {
        "CFBundleIdentifier": bundle_id,
        "CFBundleName": name,
        "CFBundleDisplayName": name,
        "CFBundleExecutable": name,
        "CFBundleIconFile": name,
        "CFBundleShortVersionString": version,
        "LSUIElement": True,
    }
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps(plist))
    (app / "Contents/MacOS" / name).write_bytes(executable)
    return app


def run(dev, prod, out, *extra):
    return subprocess.run(
        [sys.executable, str(SCRIPT), "--dev-app", str(dev), "--prod-app", str(prod),
         "--out", str(out), *extra],
        capture_output=True, text=True, check=False,
    )


class AppIdentityTest(unittest.TestCase):
    def test_same_code_and_allowed_plist_diff_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dev = bundle(root, "GlanceDev", "com.heyimteee.glance.dev", b"same-code")
            prod = bundle(root, "Glance", "com.heyimteee.glance", b"same-code")
            out = root / "id.json"
            result = run(dev, prod, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            data = json.loads(out.read_text())
            self.assertTrue(data["passed"])
            self.assertEqual(data["dev"]["executable_sha256"], data["production"]["executable_sha256"])

    def test_different_code_or_unexpected_plist_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dev = bundle(root, "GlanceDev", "com.heyimteee.glance.dev", b"dev-code")
            prod = bundle(root, "Glance", "com.heyimteee.glance", b"prod-code")
            out = root / "id.json"
            self.assertNotEqual(run(dev, prod, out).returncode, 0)
            self.assertFalse(json.loads(out.read_text())["passed"])

            prod2 = bundle(root, "Glance2", "com.heyimteee.glance", b"dev-code", version="9.9.9")
            out2 = root / "id2.json"
            self.assertNotEqual(run(dev, prod2, out2).returncode, 0)
            data = json.loads(out2.read_text())
            self.assertIn("CFBundleShortVersionString", data["unexpected_plist_diff"])


    def test_dev_pair_compares_the_proved_and_measured_builds(self):
        # --final --visible-only: "Glance Dev" (proved) and dist/Glance.app (measured) are two
        # dev bundles; the production comparison stays the default.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            proved = bundle(root, "Glance Dev", "com.heyimteee.glance.dev", b"same-code")
            measured = bundle(root, "Glance", "com.heyimteee.glance.dev", b"same-code")
            out = root / "id.json"
            result = run(proved, measured, out, "--pair", "dev-dev")
            self.assertEqual(result.returncode, 0, result.stderr)
            data = json.loads(out.read_text())
            self.assertTrue(data["passed"])
            self.assertEqual(data["pair"], "dev-dev")

            different = bundle(root, "Glance2", "com.heyimteee.glance.dev", b"other-code")
            self.assertNotEqual(run(proved, different, root / "bad.json", "--pair", "dev-dev").returncode, 0)


if __name__ == "__main__":
    unittest.main()
