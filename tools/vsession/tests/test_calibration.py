#!/usr/bin/env python3
"""Behavioural tests for the environment-bound one-time calibration record.

The record is keyed to the macOS build, hardware, display profile, compiled harness
binaries and the harness protocol version. The app build is provenance only. It is also
bound to the committed ceilings in release.toml (ADR 0006), so a final run cannot verify a
record measured against different limits.
REG-194, REG-197: see docs/regressions.md
"""
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-calibration.py"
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


def evidence(run_dir: Path, reg154_runs: int = 6, reg154_click: int = 4, current_runs: int = 10):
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
        "GATE open_ms=20 first_frame_ms=30\nGATE memory_open_mb=27.00\n"
        "GATE close10_mb=24.00\nGATE PASS\n",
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
                {"dylib", "ctl", "scenario", "user_input", "peer", "real_gate"},
            )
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

    def test_scenario_binary_change_invalidates(self):
        # REG-194
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            run_dir = Path(tmp) / "run"
            evidence(run_dir)
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)
            (Path(tmp) / "tools/vsession/build/vsession-scenario").write_bytes(
                b"scenario-v2\n"
            )
            checked = run("check", "--root", tmp, *env_args())
            self.assertEqual(checked.returncode, 1)
            self.assertIn("tools.scenario", checked.stderr)
            self.assertIn("calibration required", checked.stderr)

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
                    "open_mb = 28.0", "open_mb = 29.0"
                ),
                encoding="utf-8",
            )
            stale = run("check", "--root", tmp, *env_args())
            self.assertEqual(stale.returncode, 1)
            self.assertIn("calibration required", stale.stderr)
            self.assertIn("ceilings changed", stale.stderr)
            self.assertIn("settings.memory.open_mb", stale.stderr)
            self.assertIn("re-record", stale.stderr)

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
            (run_dir / "settings-visible.log").write_text(
                "GATE open_ms=20 first_frame_ms=30\nGATE memory_open_mb=27.00\n"
                "GATE close10_mb=24.00\nGATE fail=target4 level_open=Some(3) expected=0\n",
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
            (run_dir / "settings-visible.log").write_text(
                "GATE open_ms=20 first_frame_ms=30\nGATE memory_open_mb=27.00\n"
                "GATE close10_mb=24.00\n"
                "GATE fail=target7 graphics tag=open mb=1.00 ceiling=0.00\n",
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
            (run_dir / "settings-visible.log").write_text(
                "GATE open_ms=20 first_frame_ms=30\nGATE memory_open_mb=27.00\n"
                "GATE close10_mb=24.00\nGATE fail=target5 pane=media cpu_pct=0.4\n"
                "GATE fail=target7 cycle=2 closed_mb=25.50 first_close=24.00\n",
                encoding="utf-8",
            )
            written = write_record(tmp, run_dir)
            self.assertEqual(written.returncode, 0, written.stderr)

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
