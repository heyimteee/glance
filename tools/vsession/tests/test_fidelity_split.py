#!/usr/bin/env python3
"""Tests for the split fidelity halves and the identity/hash refusal.

The full visible/hidden run needs the Mac; these tests cover the pure split contract: the
result round trip, the app/tool/display identity check, the visible-only report, and the mode
parser. Recorded region traces come from `test_settled.py`.
"""

import copy
import importlib.util
import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPTS = ROOT / "scripts"
TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
sys.path.insert(0, str(TESTS))

import test_settled  # noqa: E402
import vsession_settled  # noqa: E402

spec = importlib.util.spec_from_file_location("vsession_fidelity",
                                              SCRIPTS / "vsession-fidelity.py")
fidelity = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fidelity)

WAKE = {"enter": 100.0, "first_frame": 100.1, "content": 100.2, "settled": 100.5}


def observation(trace_text, ignores_mouse=False):
    trace = vsession_settled.parse_region_line(trace_text)
    return vsession_settled.Observation(
        run_dir="fixture", frame=trace.frame, regions=trace.regions,
        trace_ignore=trace.trace_ignore, ignores_mouse=ignores_mouse,
        cursor_local=(340.0, 8.0), pointer_inside=True,
        geometry=test_settled.GEOMETRY, hover=test_settled.HOVER, wake=WAKE,
        settled_s=0.5)


def measured(trace_text, run_dir, rss_mb=90.0, region_ms=100.0, ignores_mouse=False):
    settled = observation(trace_text, ignores_mouse=ignores_mouse)
    return {"run_dir": Path(run_dir), "regions": trace_text, "settled": settled,
            "wake": WAKE, "hover": test_settled.HOVER,
            "geometry": test_settled.GEOMETRY, "region_ms": region_ms,
            "rss_mb": rss_mb}


class ReportTest(unittest.TestCase):
    def report(self, reference, candidate, start_events=0):
        stream = io.StringIO()
        original = fidelity.real_input_events
        fidelity.real_input_events = lambda: 0
        try:
            with redirect_stdout(stream):
                code = fidelity.report(reference, candidate,
                                       {"warm_p50_interval_ms": "8.5"},
                                       {"warm_p50_interval_ms": "8.5"},
                                       reference["run_dir"], candidate["run_dir"], start_events)
        finally:
            fidelity.real_input_events = original
        return code, stream.getvalue()

    def test_visible_only_report_is_the_same_pass_as_full(self):
        reference = measured(test_settled.ALL_TRACE, "visible")
        candidate = measured(test_settled.MINIMAL_TRACE, "hidden")
        code, output = self.report(reference, candidate)
        self.assertEqual(code, 0, output)
        self.assertIn("FIDELITY: functional parity PASS", output)
        self.assertIn("TIMING: hidden matches the visible reference within tolerance", output)
        self.assertIn("raw visible=visible hidden=hidden", output)

    def test_hidden_candidate_that_does_not_accept_the_pointer_fails(self):
        reference = measured(test_settled.ALL_TRACE, "visible")
        candidate = measured(test_settled.MINIMAL_TRACE, "hidden", ignores_mouse=True)
        code, output = self.report(reference, candidate)
        self.assertEqual(code, 1)
        self.assertIn("FAIL the hidden candidate does not accept the pointer", output)

    def test_reference_outside_the_regions_fails(self):
        reference = measured(test_settled.ALL_TRACE, "visible")
        reference["settled"] = vsession_settled.Observation(
            run_dir="fixture", frame=reference["settled"].frame,
            regions=reference["settled"].regions,
            trace_ignore=reference["settled"].trace_ignore, ignores_mouse=False,
            cursor_local=(5.0, 5.0), pointer_inside=False,
            geometry=reference["settled"].geometry, hover=reference["settled"].hover,
            wake=WAKE, settled_s=0.5)
        code, output = self.report(reference, measured(test_settled.MINIMAL_TRACE, "hidden"))
        self.assertEqual(code, 1)
        self.assertIn("outside the settled hit regions", output)


class IdentityTest(unittest.TestCase):
    def setUp(self):
        self.saved = {
            "app": {"path": "/app", "executable": "/app/exe", "sha256": "a" * 64},
            "tools": {"vsessionctl": "b" * 64, "vpointer.dylib": "c" * 64},
            "display": {"screen": [1800.0, 1169.0], "mode": {"pixel": [1800, 1169]},
                        "os": "24A1"},
        }

    def test_same_identity_has_no_mismatch(self):
        self.assertEqual(fidelity.identity_mismatches(self.saved, copy.deepcopy(self.saved)), [])

    def test_app_tool_and_display_changes_are_each_refused(self):
        for key, mutate in (
                ("app", lambda value: value["app"].update(sha256="d" * 64)),
                ("tools", lambda value: value["tools"].update(vsessionctl="e" * 64)),
                ("display", lambda value: value["display"].update(screen=[1.0, 2.0])),
                ("os", lambda value: value["display"].update(os="24A2"))):
            changed = copy.deepcopy(self.saved)
            mutate(changed)
            mismatches = fidelity.identity_mismatches(self.saved, changed)
            self.assertTrue(mismatches, key)

    def test_display_rounding_tolerates_float_noise_but_not_a_mode_change(self):
        changed = copy.deepcopy(self.saved)
        changed["display"]["screen"] = [1800.0000001, 1169.0]
        changed["display"]["mode"] = {"pixel": [1800, 1169]}
        self.assertEqual(fidelity.identity_mismatches(self.saved, changed), [])
        changed["display"]["mode"] = {"pixel": [1800, 1169], "refresh": 60.0}
        self.assertTrue(fidelity.identity_mismatches(self.saved, changed))


class ResultFileTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="fidelity-result-")
        self.path = Path(self.temp.name) / "hidden.json"
        self.identity = {
            "app": {"path": "/app", "executable": "/app/exe", "sha256": "a" * 64},
            "tools": {"vsessionctl": "b" * 64, "vpointer.dylib": "c" * 64},
            "display": {"screen": [1800.0, 1169.0], "mode": None, "os": "24A1"},
        }

    def tearDown(self):
        self.temp.cleanup()

    def test_hidden_result_round_trips_the_observation_and_hashes(self):
        candidate = measured(test_settled.MINIMAL_TRACE, "hidden-run", rss_mb=91.5,
                             region_ms=120.0)
        fidelity.write_hidden_result(self.path, self.identity, candidate,
                                     {"warm_p50_interval_ms": "8.5"}, 1000.0, 0)
        document = fidelity.load_hidden_result(self.path)
        self.assertEqual(document["kind"], "fidelity-hidden")
        self.assertEqual(document["app"], self.identity["app"])
        self.assertEqual(document["tools"], self.identity["tools"])
        self.assertEqual(document["display"], self.identity["display"])
        restored = fidelity.observation_from_result(document)
        self.assertEqual(restored.frame, candidate["settled"].frame)
        self.assertEqual(restored.regions, candidate["settled"].regions)
        self.assertEqual(document["hidden"]["pacing"]["warm_p50_interval_ms"], "8.5")
        self.assertEqual(document["hidden"]["rss_mb"], 91.5)

    def test_missing_or_wrong_schema_is_refused(self):
        self.path.write_text("{}")
        with self.assertRaises(SystemExit):
            fidelity.load_hidden_result(self.path)


class ModeTest(unittest.TestCase):
    def parse(self, argv):
        old = sys.argv
        sys.argv = argv
        try:
            return fidelity.parse_mode()
        finally:
            sys.argv = old

    def test_hidden_only_needs_no_approval_and_an_out_path(self):
        mode = self.parse(["fidelity", "--hidden-only", "--out", "F"])
        self.assertEqual(mode.kind, "hidden")
        self.assertEqual(mode.out, "F")
        self.assertIsNone(self.parse(["fidelity", "--hidden-only"]))

    def test_visible_only_needs_the_hidden_result_and_approval(self):
        mode = self.parse(["fidelity", "--visible-only", "--hidden-result", "F",
                           "--user-approved-away", "token"])
        self.assertEqual(mode.kind, "visible")
        self.assertEqual(mode.hidden_result, "F")
        self.assertIsNone(self.parse(["fidelity", "--visible-only", "--hidden-result", "F"]))

    def test_full_mode_still_requires_approval(self):
        self.assertIsNone(self.parse(["fidelity"]))
        mode = self.parse(["fidelity", "--user-approved-away", "token"])
        self.assertEqual(mode.kind, "full")

    def test_hidden_and_visible_modes_are_exclusive(self):
        self.assertIsNone(self.parse(["fidelity", "--hidden-only", "--visible-only",
                                      "--out", "F", "--hidden-result", "G",
                                      "--user-approved-away", "token"]))


class HashTest(unittest.TestCase):
    def test_identity_hashes_the_app_and_the_tools(self):
        with tempfile.TemporaryDirectory(prefix="fidelity-identity-") as directory:
            base = Path(directory)
            app = base / "Glance.app"
            (app / "Contents/MacOS").mkdir(parents=True)
            (app / "Contents/Info.plist").write_bytes(b"""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.heyimteee.glance.dev</string>
<key>CFBundleExecutable</key><string>Glance</string>
</dict></plist>""")
            (app / "Contents/MacOS/Glance").write_bytes(b"app")
            ctl = base / "vsessionctl"
            ctl.write_bytes(b"ctl")
            dylib = base / "vpointer.dylib"
            dylib.write_bytes(b"dylib")
            old = {
                "APP": fidelity.APP, "V": fidelity.V,
                "dylib_env": os.environ.get("VSESSION_DYLIB"),
            }
            fidelity.APP = app
            fidelity.V = ctl
            os.environ["VSESSION_DYLIB"] = str(dylib)
            original_identity = fidelity.identity
            try:
                saved = fidelity.identity()
            finally:
                fidelity.APP = old["APP"]
                fidelity.V = old["V"]
                if old["dylib_env"] is None:
                    os.environ.pop("VSESSION_DYLIB", None)
                else:
                    os.environ["VSESSION_DYLIB"] = old["dylib_env"]
            self.assertEqual(len(saved["app"]["sha256"]), 64)
            self.assertEqual(saved["tools"]["vsessionctl"],
                             fidelity.sha256_file(ctl))
            self.assertEqual(saved["tools"]["vpointer.dylib"],
                             fidelity.sha256_file(dylib))


if __name__ == "__main__":
    unittest.main()
