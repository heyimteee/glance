#!/usr/bin/env python3
"""Behavioural tests for the environment-bound one-time calibration record.

The record is keyed to the macOS build, hardware, display profile, compiled harness
binaries and the harness protocol version. The app build is provenance only. It is also
bound to the committed ceilings in release.toml (ADR 0006), so a final run cannot verify a
record measured against different limits.
REG-194, REG-197: see docs/regressions.md
"""
import hashlib
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = Path(os.environ.get("GLANCE_CALIBRATION_SCRIPT",
                             ROOT / "scripts/vsession-calibration.py"))
spec = importlib.util.spec_from_file_location("vsession_calibration_test", SCRIPT)
assert spec and spec.loader
cal = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cal)
COMMIT = "a" * 40
CODE = "b" * 64
BUILD = "26B131"
HW = "Mac16,1"
DISPLAY = {
    "count": 1,
    "screens": [
        {"name": "Color LCD", "width": 1800, "height": 1169, "scale": 2.0, "main": True}
    ],
}
BINARIES = {
    "tools/vsession/build/vpointer.dylib": b"dylib-v1\n",
    "tools/vsession/build/vsessionctl": b"ctl-v1\n",
    "tools/vsession/build/vsession-scenario": b"scenario-v1\n",
    "tools/vsession/user-input/build/user-input-detect": b"detect-v1\n",
    "tools/vsession/peer/dist/GlancePeer.app/Contents/MacOS/GlancePeer": b"peer-v1\n",
    "tools/vsession/build/real-input-gate": b"gate-v1\n",
}
SOURCES = {
    "tools/vsession/dylib/src/vp_route.c": "/* route v1 */\n",
    "tools/vsession/ctl/Sources/VSDriver.swift": "// driver v1\n",
    "tools/vsession/scenario/Sources/Scenarios.swift": "// scenario v1\n",
}


def run(*args):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        cwd=str(ROOT),
        check=False,
    )


def env_args(build=BUILD, hw=HW, display=DISPLAY, protocol=2):
    return [
        "--macos-build", build,
        "--hw-model", hw,
        "--display-json", json.dumps(display),
        "--protocol", str(protocol),
    ]


def fixture(root: Path):
    # The calibration record binds the committed ceilings, so every fixture needs the same
    # release.toml the product and gate read.
    (root / "release.toml").write_text(
        (ROOT / "release.toml").read_text(encoding="utf-8"), encoding="utf-8"
    )
    for name, content in {**BINARIES, **SOURCES}.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, bytes):
            path.write_bytes(content)
        else:
            path.write_text(content, encoding="utf-8")


def evidence(run_dir: Path, reg154_runs: int = 6, reg154_click: int = 4, current_runs: int = 10,
             open_mb: str = "27.00", closed_mb: str = "24.00"):
    run_dir.mkdir(parents=True, exist_ok=True)
    (run_dir / "settings-hidden").mkdir(exist_ok=True)
    (run_dir / "real-current.txt").write_text(
        f"REAL_SUMMARY runs={current_runs} keeps={current_runs} takes={current_runs} "
        f"click={current_runs} row2={current_runs} row0={current_runs} switch={current_runs} "
        f"tab={current_runs} esc={current_runs} gear={current_runs} menu={current_runs}\n"
        "REAL restored cursor=1.0,2.0 cursor_now=1.0,2.0 user_windows_unchanged=true user_ok=true\n",
        encoding="utf-8",
    )
    # REG-154 is a confirmation: the real click may be observed dead, so click != runs is fine.
    # The record only fails when no run happened.
    (run_dir / "real-reg154.txt").write_text(
        f"REAL_SUMMARY runs={reg154_runs} keeps={reg154_runs} takes={reg154_runs} click={reg154_click} "
        f"switch={reg154_runs}\n",
        encoding="utf-8",
    )
    (run_dir / "settings-visible.log").write_text(
        "GATE open_ms=20 first_frame_ms=30\n"
        "GATE switch tab=1 changed_ms=Some(12) visible_ms=12 dropped_frames=1 max_drop_ms=3 "
        "main_block_ms=2 up_gap_ms=1 send_ms=1 appkit_ms=0 handler_ms=1 select_ms=1 commit_ms=1\n"
        "GATE switch tab=2 changed_ms=Some(10) visible_ms=10 dropped_frames=0 max_drop_ms=0 "
        "main_block_ms=2 up_gap_ms=1 send_ms=1 appkit_ms=0 handler_ms=1 select_ms=1 commit_ms=1\n"
        "GATE switch tab=0 changed_ms=Some(9) visible_ms=9 dropped_frames=0 max_drop_ms=0 "
        "main_block_ms=2 up_gap_ms=1 send_ms=1 appkit_ms=0 handler_ms=1 select_ms=1 commit_ms=1\n"
        "GATE toggle preview=true enabled=true visible_ms=15 send_ms=1 commit_ms=1 "
        "frame_gaps=2 max_frame_gap_ms=20\n"
        "GATE idle pane=0 cpu_pct=0.100 seconds=10 pointer_inside=false threads=[]\n"
        "GATE idle pane=1 cpu_pct=0.050 seconds=10 pointer_inside=false threads=[]\n"
        "GATE idle pane=2 cpu_pct=0.070 seconds=10 pointer_inside=false threads=[]\n"
        "GATE level_open level=Some(0) expected=0\n"
        f"GATE memory_open_mb={open_mb} memory_open_resident_mb=30.00 open_graphics_mb=0.00\n"
        f"GATE close10_mb={closed_mb} graphics_mb=0.00\n"
        "GATE PASS\n"
        "GATE done\n",
        encoding="utf-8",
    )
    (run_dir / "settings-hidden/gate.log").write_text(
        "GATE open_ms=22 first_frame_ms=34\nGATE memory_open_mb=42.00\n"
        "GATE fail=target7 open_mb=42.00 ceiling=28.00\nGATE PASS\n",
        encoding="utf-8",
    )
    (run_dir / "settings-hidden/load.log").write_text(
        "GATE_LOAD_SUMMARY samples=100 busy_samples=10 max_other_cpu_pct=4.00 "
        "mean_other_cpu_pct=2.00 max_load1=0.50 busy=false\n",
        encoding="utf-8",
    )
    (run_dir / "settings-hidden/summary.json").write_text(
        json.dumps({"passed": True, "load_flagged": False, "failures": []}),
        encoding="utf-8",
    )
    (run_dir / "settings-compare.json").write_text(
        json.dumps({"passed": True, "load_flagged": False, "failures": [], "rows": []}),
        encoding="utf-8",
    )
    checks = [
        {"id": "gear_opens_settings", "ok": True},
        {"id": "menu_opens_settings", "ok": True},
        {"id": "tab_moves_focus", "ok": True},
        {"id": "esc_closes_settings", "ok": True},
        {"id": "sidebar_hover_changes", "ok": True},
    ]
    (run_dir / "hidden-chain.json").write_text(
        json.dumps({"scenarios": [{"checks": checks}]}), encoding="utf-8"
    )


def write_record(tmp: str, run_dir: Path, *extra):
    return run(
        "write",
        "--root", tmp,
        "--run-dir", str(run_dir),
        "--app-commit", COMMIT,
        "--app-code-sha256", CODE,
        *env_args(),
        *extra,
    )


def record_files(tmp: str):
    return sorted((Path(tmp) / "tools/vsession/calibration").glob("*.json"))


class CalibrationRecordTest(unittest.TestCase):
    def test_key_binds_environment_and_compiled_tools(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            output = run("key", "--root", tmp, *env_args())
            self.assertEqual(output.returncode, 0, output.stderr)
            key = json.loads(output.stdout)["key"]
            self.assertEqual(key["macos_build"], BUILD)
            self.assertEqual(key["hardware"]["model"], HW)
            self.assertEqual(key["display"]["count"], 1)
            self.assertEqual(key["display"]["screens"][0]["width"], 1800)
            self.assertEqual(key["display"]["screens"][0]["scale"], 2.0)
            self.assertEqual(key["protocol"], 2)
            self.assertEqual(
                set(key["tools"]),
                {"dylib", "ctl", "user_input", "peer", "real_gate"},
            )
            # #164: the scenario binary is provenance only, never part of the key.
            self.assertNotIn("scenario", json.dumps(key))
            self.assertNotIn("app", json.dumps(key))
            self.assertNotIn("provenance", json.dumps(key))

    def test_key_does_not_read_the_app_build(self):
        # The key is the environment and the compiled tools; the app build is provenance only.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            first = run("key", "--root", tmp, *env_args())
            self.assertEqual(first.returncode, 0, first.stderr)
            app = Path(tmp) / "dist/Glance.app/Contents/MacOS/Glance"
            app.parent.mkdir(parents=True)
            app.write_bytes(b"a rebuilt app\n")
            second = run("key", "--root", tmp, *env_args())
            self.assertEqual(second.returncode, 0, second.stderr)
            self.assertEqual(
                json.loads(first.stdout)["key_id"],
                json.loads(second.stdout)["key_id"],
            )

    def test_comment_only_tool_edit_does_not_invalidate(self):
        # REG-194
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            for name in (
                "tools/vsession/ctl/Sources/VSDriver.swift",
                "tools/vsession/scenario/Sources/Scenarios.swift",
                "tools/vsession/dylib/src/vp_route.c",
            ):
                source = Path(tmp) / name
                source.write_text(
                    source.read_text(encoding="utf-8") + "// a comment-only edit\n",
                    encoding="utf-8",
                )
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 0, checked.stderr)
            self.assertIn("calibration OK", checked.stdout)

    def test_scenario_binary_change_does_not_invalidate(self):
        # #164: an app or Scenario change must not retire the record; the scenario
        # binary is recorded as provenance only and never keys the record.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            record = json.loads(record_files(tmp)[0].read_text(encoding="utf-8"))
            self.assertNotIn("scenario", record["key"]["tools"])
            self.assertEqual(
                record["provenance"]["scenario_sha256"],
                hashlib.sha256(b"scenario-v1\n").hexdigest(),
            )
            self.assertEqual(record["required_real_cursor_rounds"], 10)
            scenario_source = Path(tmp) / "tools/vsession/scenario/Sources/Scenarios.swift"
            scenario_source.write_text(
                scenario_source.read_text(encoding="utf-8") + "// a new scenario\n",
                encoding="utf-8",
            )
            (Path(tmp) / "tools/vsession/build/vsession-scenario").write_bytes(
                b"scenario-v2\n"
            )
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 0, checked.stderr)
            self.assertIn("calibration OK", checked.stdout)
            # A missing scenario binary cannot retire the pointer-path record either.
            (Path(tmp) / "tools/vsession/build/vsession-scenario").unlink()
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 0, checked.stderr)

    def test_pointer_path_tool_changes_invalidate(self):
        # #164: every compiled pointer-path tool keys the record.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            for relative, role in (
                ("tools/vsession/build/vpointer.dylib", "dylib"),
                ("tools/vsession/build/vsessionctl", "ctl"),
                ("tools/vsession/user-input/build/user-input-detect", "user_input"),
                (
                    "tools/vsession/peer/dist/GlancePeer.app/Contents/MacOS/GlancePeer",
                    "peer",
                ),
                ("tools/vsession/build/real-input-gate", "real_gate"),
            ):
                path = Path(tmp) / relative
                path.write_bytes(b"pointer-tool-v2\n")
                checked = run("check", "--root", tmp, *env_args())
                self.assertEqual(checked.returncode, 1, role)
                self.assertIn(f"tools.{role}", checked.stderr)
                self.assertIn("calibration required", checked.stderr)
                path.write_bytes(BINARIES[relative])
                restored = run("check", "--root", tmp, *env_args())
                self.assertEqual(restored.returncode, 0, role)

    def test_legacy_scenario_keyed_record_survives_a_scenario_change(self):
        # A record written before #164 (scenario in its key) is not retired by the
        # scenario binary alone, but a pointer-tool change still retires it.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            record_file = record_files(tmp)[0]
            record = json.loads(record_file.read_text(encoding="utf-8"))
            scenario = Path(tmp) / "tools/vsession/build/vsession-scenario"
            record["key"]["tools"]["scenario"] = cal._sha256(scenario)
            record["key_id"] = cal.key_digest(record["key"])
            legacy_path = cal.record_path(Path(tmp), record["key"])
            record_file.write_text(
                json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
            record_file.rename(legacy_path)
            shutil.move(
                str(record_file.with_suffix(".d")), str(legacy_path.with_suffix(".d"))
            )
            scenario.write_bytes(b"scenario-v2\n")
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 0, checked.stderr)
            (Path(tmp) / "tools/vsession/build/vpointer.dylib").write_bytes(b"v2\n")
            stale = run("check", "--root", tmp, *env_args())
            self.assertEqual(stale.returncode, 1)
            self.assertIn("tools.dylib", stale.stderr)

    def test_app_build_is_provenance_not_key(self):
        # REG-194
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            checked = run(
                "check",
                "--root", tmp,
                "--app-commit", "c" * 40,
                "--app-code-sha256", "d" * 64,
                *env_args(),
            )
            self.assertEqual(checked.returncode, 0, checked.stderr)
            self.assertIn("calibration OK", checked.stdout)
            self.assertIn(f"app_commit={COMMIT[:12]}", checked.stdout)

    def test_valid_record_passes_and_is_keyed_by_environment(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            records = record_files(tmp)
            self.assertEqual(len(records), 1)
            self.assertTrue(records[0].name.startswith(f"{BUILD}-"))
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 0, checked.stderr)
            self.assertIn("calibration OK", checked.stdout)
            self.assertIn("protocol=2", checked.stdout)

    def test_each_key_field_is_reported_when_it_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            two_screens = {
                "count": 2,
                "screens": DISPLAY["screens"] + [
                    {"name": "DELL U2720Q", "width": 2560, "height": 1440,
                     "scale": 1.0, "main": False}
                ],
            }
            for args, needle in (
                (env_args(build="27A1"), "macos_build"),
                (env_args(hw="Mac17,1"), "hardware.model"),
                (env_args(display=two_screens), "display"),
                (env_args(protocol=3), "protocol"),
            ):
                stale = run("check", "--root", tmp, *args)
                self.assertEqual(stale.returncode, 1, args)
                self.assertIn("calibration required", stale.stderr)
                self.assertIn(needle, stale.stderr, args)

    def test_missing_tool_binary_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            (Path(tmp) / "tools/vsession/build/real-input-gate").unlink()
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 1)
            self.assertIn("missing tool binary", checked.stderr)
            self.assertIn("real-input-gate", checked.stderr)

    def test_record_binds_the_committed_ceilings(self):
        # REG-197
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 0, checked.stderr)

            release = Path(tmp) / "release.toml"
            release.write_text(
                release.read_text(encoding="utf-8").replace(
                    "open_mb = 33.0", "open_mb = 34.0"
                ),
                encoding="utf-8",
            )
            stale = run("check", "--root", tmp, *env_args())
            self.assertEqual(stale.returncode, 1)
            self.assertIn("calibration required", stale.stderr)
            self.assertIn("ceilings changed", stale.stderr)
            self.assertIn("settings.memory.open_mb", stale.stderr)
            self.assertIn("re-record", stale.stderr)

    def test_visible_memory_range_verdict_is_recorded(self):
        # The record stores the floor, the maximum and the verdict for each memory row; an
        # above-floor reading passes and is not turned into the goal (ADR 0006, #176). The log
        # is a complete, valid Settings run: the strict parser needs GATE done and both numbers.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture(root)
            run_dir = root / "run"
            evidence(run_dir, open_mb="28.50")
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            record = json.loads(record_files(tmp)[0].read_text(encoding="utf-8"))
            visible = record["visible_memory"]
            self.assertEqual(visible["open_floor_mb"], 28.0)
            self.assertEqual(visible["open_max_mb"], 33.0)
            self.assertEqual(visible["open_verdict"], "above_floor")
            self.assertEqual(visible["after_floor_mb"], 24.4)
            self.assertEqual(visible["after_max_mb"], 29.4)
            self.assertEqual(visible["after_verdict"], "within")
            self.assertTrue(visible["passed"])

    def test_partial_visible_log_is_refused_with_memory_ranges(self):
        # #176 adds the floor report; it never softens item 19. A log that lost `GATE done`,
        # the open number or the close number has nothing to classify, so memory must not be
        # recorded as passed (the old range parser defaulted memory_passed to true here).
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture(root)
            ceilings = cal.release_ceilings.load(root)
            base = root / "base"
            evidence(base)
            text = (base / "settings-visible.log").read_text(encoding="utf-8")
            kept_without = lambda needle: "".join(
                line for line in text.splitlines(keepends=True) if needle not in line
            )
            mutations = {
                "empty": ("", None, None),
                "no-done": (text.replace("GATE done\n", ""), "within", "within"),
                "no-open-number": (kept_without("GATE memory_open_mb="), None, "within"),
                "no-close-number": (kept_without("GATE close10_mb="), "within", None),
                "done-without-memory": (
                    "GATE open_ms=20 first_frame_ms=30\nGATE PASS\nGATE done\n", None, None
                ),
            }
            for label, (content, open_verdict, after_verdict) in mutations.items():
                parsed = cal.parse_settings_gate(content, ceilings=ceilings)
                self.assertFalse(parsed["memory_passed"], label)
                self.assertFalse(parsed["passed"], label)
                self.assertEqual(parsed["open_verdict"], open_verdict, label)
                self.assertEqual(parsed["after_verdict"], after_verdict, label)
                case = root / f"case-{label}"
                shutil.copytree(base, case)
                (case / "settings-visible.log").write_text(content, encoding="utf-8")
                refused = write_record(tmp, case)
                self.assertNotEqual(
                    refused.returncode, 0, f"{label} was accepted: {refused.stdout}"
                )

    def test_write_refuses_without_the_committed_ceilings(self):
        # REG-197
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            (Path(tmp) / "release.toml").unlink()
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            refused = write_record(tmp, run_dir)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("release.toml", refused.stderr)

    def test_legacy_app_bound_record_requires_re_record(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            calibration = Path(tmp) / "tools/vsession/calibration"
            calibration.mkdir(parents=True)
            (calibration / f"{BUILD}-0123456789abcdef.json").write_text(
                json.dumps(
                    {
                        "schema": 2,
                        "macos_build": BUILD,
                        "tool_hash": "0" * 64,
                        "app": {"commit": COMMIT, "executable_sha256": CODE},
                    }
                ),
                encoding="utf-8",
            )
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 1)
            self.assertIn("calibration required", checked.stderr)
            self.assertIn("re-record", checked.stderr)
            self.assertIn("--user-approved-away", checked.stderr)

    def test_write_requires_this_runs_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            refused = run(
                "write",
                "--root", tmp,
                "--app-commit", COMMIT,
                "--app-code-sha256", CODE,
                *env_args(),
            )
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("run-dir", refused.stderr)

    def test_tampered_evidence_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            stored = record_files(tmp)[0].with_suffix(".d")
            (stored / "real-current.txt").write_text("tampered\n", encoding="utf-8")
            tampered = run("check", "--root", tmp, *env_args())
            self.assertNotEqual(tampered.returncode, 0)
            self.assertIn("tampered", tampered.stderr)

    def test_failed_result_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir, current_runs=9)
            refused = write_record(tmp, run_dir)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("failed evidence", refused.stderr)

    def test_ten_real_cursor_rounds_are_required(self):
        # FAST-135: the user withdrew 3 rounds; a 10 % failure needs ten rounds to be caught
        # with the same chance as the slow path.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir, current_runs=9)
            refused = write_record(tmp, run_dir)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("real_current", refused.stderr)

    def test_three_round_switch_is_explicit_and_the_default_refuses_it(self):
        # #164: 3 rounds is a switch, default strictly 10 until the user says yes.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir, current_runs=3)
            written = write_record(tmp, run_dir, "--real-cursor-rounds", "3")
            self.assertEqual(written.returncode, 0, written.stderr)
            record = json.loads(record_files(tmp)[0].read_text(encoding="utf-8"))
            self.assertEqual(record["required_real_cursor_rounds"], 3)
            self.assertEqual(record["results"]["real_current"]["runs"], 3)
            self.assertEqual(record["results"]["real_current"]["required_runs"], 3)

            refused = run("check", "--root", tmp, *env_args())
            self.assertEqual(refused.returncode, 1)
            self.assertIn("calibration required", refused.stderr)
            self.assertIn("requires 10", refused.stderr)
            self.assertIn("3 rounds", refused.stderr)

            switched = run(
                "check", "--root", tmp, *env_args(), "--real-cursor-rounds", "3"
            )
            self.assertEqual(switched.returncode, 0, switched.stderr)
            self.assertIn("calibration OK", switched.stdout)

            for rounds in ("4", "10"):
                refused = run(
                    "check", "--root", tmp, *env_args(),
                    "--real-cursor-rounds", rounds,
                )
                self.assertEqual(refused.returncode, 1, rounds)
                self.assertIn(f"requires {rounds}", refused.stderr)

    def test_explicit_three_round_check_accepts_a_ten_round_record(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            checked = run(
                "check", "--root", tmp, *env_args(), "--real-cursor-rounds", "3"
            )
            self.assertEqual(checked.returncode, 0, checked.stderr)
            self.assertIn("calibration OK", checked.stdout)

    def test_real_cursor_rounds_below_three_are_refused_everywhere(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir, current_runs=3)
            for rounds in ("2", "0"):
                refused_write = write_record(
                    tmp, run_dir, "--real-cursor-rounds", rounds
                )
                self.assertEqual(refused_write.returncode, 64, rounds)
                self.assertIn("--real-cursor-rounds", refused_write.stderr)
                refused_check = run(
                    "check", "--root", tmp, *env_args(),
                    "--real-cursor-rounds", rounds,
                )
                self.assertEqual(refused_check.returncode, 64, rounds)
                self.assertIn("--real-cursor-rounds", refused_check.stderr)

    def test_three_round_switch_still_needs_three_passing_rounds(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir, current_runs=2)
            refused = write_record(tmp, run_dir, "--real-cursor-rounds", "3")
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("real_current", refused.stderr)
            evidence(run_dir, current_runs=3)
            current = run_dir / "real-current.txt"
            current.write_text(
                current.read_text(encoding="utf-8").replace(
                    "runs=3 keeps=3 takes=3", "runs=3 keeps=2 takes=3"
                ),
                encoding="utf-8",
            )
            refused = write_record(tmp, run_dir, "--real-cursor-rounds", "3")
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("real_current", refused.stderr)

    def test_required_rounds_tamper_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            record_file = record_files(tmp)[0]
            record = json.loads(record_file.read_text(encoding="utf-8"))
            record["required_real_cursor_rounds"] = 3
            record_file.write_text(
                json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 1)
            self.assertIn("required_real_cursor_rounds", checked.stderr)

    def test_every_real_cursor_round_must_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            current = run_dir / "real-current.txt"
            current.write_text(
                current.read_text(encoding="utf-8").replace(
                    "runs=10 keeps=10 takes=10", "runs=10 keeps=9 takes=10"
                ),
                encoding="utf-8",
            )
            refused = write_record(tmp, run_dir)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("real_current", refused.stderr)

    def test_schema6_needs_no_reg154_or_hidden_settings(self):
        # FAST-135: the old-build REG-154 confirmation and the duplicate hidden Settings gate
        # left the away run. The record still needs the visible Settings log, the real-cursor
        # oracle and the hidden chain.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            (run_dir / "real-reg154.txt").unlink()
            (run_dir / "settings-compare.json").unlink()
            shutil.rmtree(run_dir / "settings-hidden")
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 0, checked.stderr)
            self.assertIn("calibration OK", checked.stdout)
            record = json.loads(record_files(tmp)[0].read_text(encoding="utf-8"))
            names = {entry["name"] for entry in record["evidence"]}
            self.assertEqual(
                names,
                {"real-current.txt", "settings-visible.log", "hidden-chain.json"},
            )
            self.assertEqual(record["schema"], 6)
            self.assertNotIn("real_reg154", record["results"])
            self.assertNotIn("settings_hidden", record["results"])

    def test_schema6_accepts_the_fallback_bundles_extra_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            record = json.loads(record_files(tmp)[0].read_text(encoding="utf-8"))
            names = {entry["name"] for entry in record["evidence"]}
            self.assertIn("real-reg154.txt", names)
            self.assertIn("settings-hidden/gate.log", names)
            self.assertIn("settings-compare.json", names)
            self.assertEqual(record["results"]["real_reg154"]["runs"], 6)
            self.assertEqual(
                record["memory"]["hidden"]["tier"], "deferred-to-visible"
            )
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 0, checked.stderr)

    def test_visible_settings_contract_failure_is_refused(self):
        # The hidden Settings gate left the away run (FAST-135). The visible Settings log must
        # still fail on every contract target it could fail on, not only on memory.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            visible = run_dir / "settings-visible.log"
            visible.write_text(
                visible.read_text(encoding="utf-8").replace(
                    "GATE PASS\n", "GATE fail=target4 level_open=Some(3) expected=0\n"
                ),
                encoding="utf-8",
            )
            refused = write_record(tmp, run_dir)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("settings_visible_contract", refused.stderr)

    def test_visible_memory_failure_including_graphics_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            visible = run_dir / "settings-visible.log"
            visible.write_text(
                visible.read_text(encoding="utf-8").replace(
                    "GATE PASS\n",
                    "GATE fail=target7 graphics tag=open mb=1.00 ceiling=0.00\n",
                ),
                encoding="utf-8",
            )
            refused = write_record(tmp, run_dir)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("settings_visible_memory", refused.stderr)

    def test_known_visible_settings_exceptions_do_not_block(self):
        # The lead's morning rule (FAST-135): fail=target5 pane= and fail=target7 cycle= are
        # known v1.3.4 residuals and do not stop the run.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            visible = run_dir / "settings-visible.log"
            visible.write_text(
                visible.read_text(encoding="utf-8").replace(
                    "GATE PASS\n",
                    "GATE fail=target5 pane=media cpu_pct=0.4\n"
                    "GATE fail=target7 cycle=2 closed_mb=25.50 first_close=24.00\n",
                ),
                encoding="utf-8",
            )
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)

    def test_empty_or_truncated_required_evidence_is_refused(self):
        # FAST-135 item 19: a missing GATE done, a missing memory number or any missing
        # certified number must never be recorded as a pass. Start from a valid run, then
        # empty, truncate and line-drop every required evidence file.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            base = Path(tmp) / "base"
            evidence(base)
            for name in ("real-current.txt", "settings-visible.log", "hidden-chain.json"):
                text = (base / name).read_text(encoding="utf-8")
                mutations = [
                    ("empty", ""),
                    ("first-third", text[: max(1, len(text) // 3)]),
                    ("half", text[: max(1, len(text) // 2)]),
                    ("drop-tail", text[: -max(1, len(text) // 10)]),
                ]
                for line in text.splitlines(keepends=True):
                    if line.strip():
                        mutations.append((f"without:{line[:24]}", text.replace(line, "", 1)))
                for label, content in mutations:
                    case = Path(tmp) / f"case-{name.replace('/', '-')}-{len(label)}-{abs(hash(label))}"
                    shutil.copytree(base, case)
                    (case / name).write_text(content, encoding="utf-8")
                    refused = write_record(tmp, case)
                    self.assertNotEqual(
                        refused.returncode, 0, f"{name} {label} was accepted: {refused.stdout}"
                    )

    def test_empty_load_summary_is_not_a_pass(self):
        # A load summary with zero samples has no evidence; it must not be recorded as passed.
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "load.log"
            path.write_text("GATE_LOAD_SUMMARY samples=0 busy_samples=0\n", encoding="utf-8")
            result = cal.parse_load(path)
            self.assertFalse(result["passed"])

    def test_hidden_chain_missing_any_required_check_is_refused(self):
        checks = (
            "gear_opens_settings",
            "menu_opens_settings",
            "tab_moves_focus",
            "esc_closes_settings",
            "sidebar_hover_changes",
        )
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            base = Path(tmp) / "base"
            evidence(base)
            data = json.loads((base / "hidden-chain.json").read_text(encoding="utf-8"))
            for missing in checks:
                case = Path(tmp) / f"case-{missing}"
                shutil.copytree(base, case)
                mutated = json.loads(json.dumps(data))
                mutated["scenarios"][0]["checks"] = [
                    check for check in mutated["scenarios"][0]["checks"]
                    if check["id"] != missing
                ]
                (case / "hidden-chain.json").write_text(
                    json.dumps(mutated), encoding="utf-8"
                )
                refused = write_record(tmp, case)
                self.assertNotEqual(refused.returncode, 0, f"missing {missing} was accepted")

    def test_visible_log_missing_any_certified_number_is_refused(self):
        required = (
            "GATE open_ms=",
            "GATE switch tab=1 ",
            "GATE switch tab=2 ",
            "GATE switch tab=0 ",
            "GATE toggle ",
            "GATE idle pane=0 ",
            "GATE idle pane=1 ",
            "GATE idle pane=2 ",
            "GATE level_open ",
            "GATE memory_open_mb=",
            "GATE close10_mb=",
            "GATE done",
        )
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            base = Path(tmp) / "base"
            evidence(base)
            for needle in required:
                case = Path(tmp) / f"case-{abs(hash(needle))}"
                shutil.copytree(base, case)
                log = case / "settings-visible.log"
                kept = [line for line in log.read_text(encoding="utf-8").splitlines(True)
                        if needle not in line]
                log.write_text("".join(kept), encoding="utf-8")
                refused = write_record(tmp, case)
                self.assertNotEqual(refused.returncode, 0, f"missing {needle!r} was accepted")

    def test_check_refuses_a_record_with_missing_numbers(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            record_file = record_files(tmp)[0]
            record = json.loads(record_file.read_text(encoding="utf-8"))
            stored = record_file.with_suffix(".d") / "settings-visible.log"
            text = stored.read_text(encoding="utf-8")
            stored.write_text(
                text.replace("GATE idle pane=2 cpu_pct=0.070 seconds=10 pointer_inside=false threads=[]\n", ""),
                encoding="utf-8",
            )
            digest = cal._sha256(stored)
            for entry in record["evidence"]:
                if entry["name"] == "settings-visible.log":
                    entry["sha256"] = digest
            record["results"] = cal.collect_evidence(stored.parent, cal.release_ceilings.load(Path(tmp)))[0]
            record_file.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 1)
            self.assertIn("settings_visible_numbers", checked.stderr)

    def test_override_window_level_is_refused(self):
        # The visible Settings stage must run at the shipped level; a record from a run with
        # GLANCE_SETTINGS_ABOVE_DISCORD is not the user's level and is refused.
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            log = run_dir / "settings-visible.log"
            log.write_text(
                log.read_text(encoding="utf-8").replace(
                    "GATE level_open level=Some(0) expected=0",
                    "GATE level_open level=Some(4) expected=4",
                ),
                encoding="utf-8",
            )
            refused = write_record(tmp, run_dir)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("settings_visible_level", refused.stderr)

    def test_schema5_record_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            record_file = record_files(tmp)[0]
            record = json.loads(record_file.read_text(encoding="utf-8"))
            record["schema"] = 5
            record_file.write_text(
                json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
            refused = run("check", "--root", tmp, *env_args())
            self.assertEqual(refused.returncode, 1)
            self.assertIn("schema", refused.stderr)
            self.assertIn("need 6", refused.stderr)
            self.assertIn("re-record", refused.stderr)

    def test_check_refuses_a_different_live_app(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            refused = run(
                "check",
                "--root", tmp,
                "--require-live-app",
                "--app-commit", "c" * 40,
                "--app-code-sha256", CODE,
                *env_args(),
            )
            self.assertEqual(refused.returncode, 1)
            self.assertIn("recorded app is not the app being proved", refused.stderr)


if __name__ == "__main__":
    unittest.main()
