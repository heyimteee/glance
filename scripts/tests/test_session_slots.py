#!/usr/bin/env python3
"""Linux tests for ADR 0013 session slots in the shell/Python layer.

The Swift ctl/scenario and the ObjC dylib need macOS to run, so this suite pins the
script-side contract with stub binaries: scripts must capture the run directory from the
`vsessionctl start` JSON and pass it back with `--session`, never reading the shared
`current` pointer or issuing an unqualified `stop` (which could stop another lane's
session). It also proves `vsession-fidelity.py` stops its explicit session even when the
measurement fails, so a mid-run failure never leaves a stale slot lock behind.
"""
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPTS = REPO / "scripts"

SLOT_SCRIPTS = [
    "vsession-hidden-consistency.sh",
    "vsession-settings-seam.sh",
    "vsession-settings-clipping-repro.sh",
    "vsession-settings-page-build.sh",
    "vsession-soak.sh",
    "vsession-compact-time-hidden.sh",
]


def read_script(name):
    return (SCRIPTS / name).read_text()


class ScriptStructureTest(unittest.TestCase):
    def test_scripts_stop_only_their_own_session(self):
        for name in SLOT_SCRIPTS:
            text = read_script(name)
            self.assertIn("stop --session", text, name)
            self.assertNotIn('"$V" stop >', text, f"{name} still stops unqualified")
            self.assertNotIn("glance-vsession/current\"", text,
                             f"{name} still reads the shared current pointer")
            self.assertNotIn("cat \"$HOME/Library/Caches/glance-vsession/current\"",
                             text, name)

    def test_start_json_supplies_the_run_dir(self):
        hidden = read_script("vsession-hidden-consistency.sh")
        compact = read_script("vsession-compact-time-hidden.sh")
        for name, text in (("hidden-consistency", hidden), ("compact-time", compact)):
            self.assertIn('["session"]["runDir"]', text, name)
        for name in ("vsession-settings-seam.sh", "vsession-settings-clipping-repro.sh",
                     "vsession-settings-page-build.sh"):
            self.assertIn('["session"]["runDir"]', read_script(name), name)

    def test_soak_keeps_no_settings_qa_and_passes_its_slot(self):
        text = read_script("vsession-soak.sh")
        # #175 behaviour is preserved verbatim: both scenario shapes stay on the
        # shipped (non-QA) Settings focus path.
        self.assertEqual(text.count("--no-settings-qa"), 2)
        # The slot reaches the scenario through the exported env, keeping its argv stable.
        self.assertIn('export VSESSION_SLOT="$SLOT"', text)
        self.assertNotIn("refusing to soak with a current session", text)
        self.assertIn("current-$SLOT", text)


class SlotRangeSafetyTest(unittest.TestCase):
    """ADR 0013 addendum: hidden slots clamp to 0..=1 below wallpaper base+17."""

    def test_tools_reject_slots_above_one(self):
        core = (REPO / "tools/vsession/ctl/Sources/VSCore.swift").read_text()
        self.assertIn("guard (0...1).contains(value)", core)
        self.assertIn("wallpaper begins at base + 17", core)
        self.assertIn('["0", "1"]', core)
        self.assertNotIn("0...3", core)
        for relative in (
            "tools/vsession/ctl/Sources/main.swift",
            "tools/vsession/scenario/Sources/main.swift",
        ):
            text = (REPO / relative).read_text()
            self.assertIn("0...1", text, relative)
            self.assertIn("wallpaper begins at base + 17", text, relative)
            self.assertNotIn("0...3", text, relative)


class StartTimeoutCleanupTest(unittest.TestCase):
    """A timed-out start/scenario must fail closed: release the app,
    its slot lock and its pointers instead of leaking the session
    into later runs (round-3 slot1 leak). The Swift cannot compile on
    Linux, so this pins the cleanup structure in the sources."""

    def test_start_session_stops_on_every_post_launch_failure(self):
        text = (REPO / "tools/vsession/ctl/Sources/VSSession.swift").read_text()
        # One catch around the whole post-launch section stops the app
        # before rethrowing (covers install_abort, no-window and the
        # preflight sendCommand throwing on timeout).
        self.assertIn("try? stopSession(session)\n        throw error", text)
        self.assertIn("must release the slot", text)

    def test_start_session_liveness_gate_after_preflight(self):
        # A slot whose app answers preflight then stops polling its
        # command FIFO (round-3 slot1 silence) must fail fast at start
        # with a clear error, releasing the slot via the catch above,
        # instead of hanging every later runner command.
        text = (REPO / "tools/vsession/ctl/Sources/VSSession.swift").read_text()
        self.assertIn("unresponsive after preflight", text)
        self.assertIn('sendCommand(session, "state", timeout: 3)', text)

    def test_liveness_gate_distinguishes_exited_from_unresponsive(self):
        # Round-5 evidence: the slot1 pid is GONE by liveness check
        # (app exited after preflight, no crash report), not merely
        # hung. The error must say which, by checking pid liveness.
        text = (REPO / "tools/vsession/ctl/Sources/VSSession.swift").read_text()
        self.assertIn("app exited after preflight", text)
        self.assertIn("processAlive(session.pid)", text)

    def test_stop_session_cleans_up_before_identity_refusal(self):
        text = (REPO / "tools/vsession/ctl/Sources/VSSession.swift").read_text()
        # A pid-identity mismatch must not skip lock/pointer cleanup:
        # the refusal is recorded, cleanup runs, then the throw fires.
        self.assertIn("identityError", text)
        self.assertIn("if let identityError", text)

    def test_scenario_main_defers_stop_on_throw_paths(self):
        text = (REPO / "tools/vsession/scenario/Sources/main.swift").read_text()
        self.assertIn("Fail closed on every throw path", text)
        self.assertIn("defer {", text)

    def test_ctl_start_stops_session_when_extra_preflight_times_out(self):
        text = (REPO / "tools/vsession/ctl/Sources/main.swift").read_text()
        self.assertIn("try? stopSession(session)", text)


class SoakSlotBehaviourTest(unittest.TestCase):
    """Run vsession-soak.sh against stub ctl/scenario binaries in slot 1."""

    def setUp(self):
        self.temp = Path(tempfile.mkdtemp(prefix="glance-soak-slot-"))
        self.root = self.temp / "repo"
        (self.root / "scripts").mkdir(parents=True)
        shutil.copy(REPO / "scripts/evidence-archive.sh", self.root / "scripts")
        plist = self.temp / "PlistBuddy"
        plist.write_text("#!/bin/sh\nprintf 'com.heyimteee.glance.dev\\n'\n")
        plist.chmod(0o755)
        text = (REPO / "scripts/vsession-soak.sh").read_text().replace(
            "/usr/libexec/PlistBuddy", str(plist))
        (self.root / "scripts/vsession-soak.sh").write_text(text)
        (self.root / "scripts/vsession-soak.sh").chmod(0o755)
        self.app = self.temp / "Glance.app"
        (self.app / "Contents").mkdir(parents=True)
        (self.app / "Contents/Info.plist").write_text("")
        self.home = self.temp / "home"
        (self.home / "Library/Caches/glance-vsession").mkdir(parents=True)
        self.run_dir = self.temp / "slot1-run"
        self.ctl_log = self.temp / "ctl.log"
        self.scenario_log = self.temp / "scenario.log"
        self.ctl = self.temp / "ctl"
        self.ctl.write_text(
            "#!/bin/sh\n"
            "printf '%s\\n' \"$*\" >> \"$CTL_LOG\"\n"
            "if [ \"${1:-}\" = focus ]; then\n"
            "  printf '{\"front\":\"Fake\",\"front_pid\":1,"
            "\"front_bundle\":\"com.example.fake\"}\\n'\n"
            "fi\n"
            "if [ \"${1:-}\" = stop ]; then\n"
            "  prev=''; target=''\n"
            "  for a in \"$@\"; do if [ \"$prev\" = --session ]; then target=$a; fi; prev=$a; done\n"
            "  ptr=\"$HOME/Library/Caches/glance-vsession/current-1\"\n"
            "  if [ -f \"$ptr\" ] && [ \"$(cat \"$ptr\")\" = \"$target\" ]; then rm -f \"$ptr\"; fi\n"
            "fi\n"
            "exit 0\n"
        )
        self.ctl.chmod(0o755)
        self.scenario = self.temp / "scenario"
        self.scenario.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "pathlib.Path(os.environ['SCENARIO_LOG']).write_text(\n"
            "    ' '.join(sys.argv) + ' slot=' + os.environ.get('VSESSION_SLOT', ''))\n"
            "run = pathlib.Path(os.environ['STUB_RUN_DIR'])\n"
            "run.mkdir(parents=True, exist_ok=True)\n"
            "ptr = pathlib.Path(os.environ['HOME']) / 'Library/Caches/glance-vsession/current-1'\n"
            "ptr.write_text(str(run))\n"
            "print(json.dumps({'ok': True, 'scenario': 'chain', 'session': str(run),\n"
            "                  'pass': 1, 'fail': 0,\n"
            "                  'checks': [{'id': 'ok', 'ok': True}]}, indent=2))\n"
        )
        self.scenario.chmod(0o755)
        self.out = self.temp / "out"

    def tearDown(self):
        shutil.rmtree(self.temp, ignore_errors=True)

    def test_soak_stops_its_extracted_run_dir_in_its_slot(self):
        env = dict(os.environ)
        env.update(
            HOME=str(self.home),
            VSESSION_CTL=str(self.ctl),
            VSESSION_SCENARIO=str(self.scenario),
            VSESSION_SOAK_MODE="chained",
            VSESSION_SOAK_OUT=str(self.out),
            VSESSION_FIXED=str(self.app),
            VSESSION_SLOT="1",
            CTL_LOG=str(self.ctl_log),
            SCENARIO_LOG=str(self.scenario_log),
            STUB_RUN_DIR=str(self.run_dir),
        )
        env.pop("GLANCE_USER_INPUT_WATCH", None)
        result = subprocess.run(
            ["sh", str(self.root / "scripts/vsession-soak.sh"), "1"],
            env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.assertEqual(result.returncode, 0, result.stdout)
        ctl_calls = self.ctl_log.read_text().splitlines()
        self.assertIn(f"stop --session {self.run_dir}", ctl_calls)
        self.assertNotIn("stop", ctl_calls)
        scenario_argv = self.scenario_log.read_text()
        self.assertIn("slot=1", scenario_argv)
        self.assertIn("--no-settings-qa", scenario_argv)
        pointer = self.home / "Library/Caches/glance-vsession/current-1"
        self.assertFalse(pointer.exists())


class FidelitySlotTest(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp(prefix="glance-fidelity-slot-"))
        self.run_dir = self.temp / "runs" / "slot-0-run"
        self.log = self.temp / "ctl.log"
        self.ctl = self.temp / "vsessionctl"
        script = (
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "pathlib.Path(os.environ['FIDELITY_LOG']).write_text(\n"
            "    pathlib.Path(os.environ['FIDELITY_LOG']).read_text() + json.dumps(sys.argv[1:]) + '\\n'\n"
            "    if pathlib.Path(os.environ['FIDELITY_LOG']).exists() else json.dumps(sys.argv[1:]) + '\\n')\n"
            "run = pathlib.Path(os.environ['FIDELITY_RUN_DIR'])\n"
            "if sys.argv[1:2] == ['start']:\n"
            "    (run / 'app.log').parent.mkdir(parents=True, exist_ok=True)\n"
            "    (run / 'app.log').write_text('PACING_PROBE_SUMMARY warm_p50_interval_ms=8.5\\n')\n"
            "    print(json.dumps({'ok': True, 'slot': 0,\n"
            "                      'session': {'runDir': str(run), 'pid': 4242}}))\n"
            "else:\n"
            "    print(json.dumps({'ok': True}))\n"
        )
        self.ctl.write_text(script)
        self.ctl.chmod(0o755)
        self.wrong = self.temp / "wrong-current"
        self.wrong.write_text(str(self.temp / "wrong-run"))
        os.environ["FIDELITY_LOG"] = str(self.log)
        os.environ["FIDELITY_RUN_DIR"] = str(self.run_dir)
        sys.path.insert(0, str(SCRIPTS))
        spec = importlib.util.spec_from_file_location(
            "vsession_fidelity_slots", SCRIPTS / "vsession-fidelity.py")
        self.fidelity = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.fidelity)
        self.fidelity.V = self.ctl
        self.fidelity.APP = self.temp / "Glance.app"
        self.fidelity.CURRENT = self.wrong

    def tearDown(self):
        shutil.rmtree(self.temp, ignore_errors=True)
        os.environ.pop("FIDELITY_LOG", None)
        os.environ.pop("FIDELITY_RUN_DIR", None)

    def calls(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines() if line.strip()]

    def test_start_returns_run_dir_from_start_json_not_current(self):
        result = self.fidelity.start(True, "slots-start")
        self.assertEqual(result, self.run_dir)

    def test_stop_passes_the_explicit_session(self):
        self.fidelity.stop(self.run_dir)
        self.assertEqual(self.calls(), [["stop", "--session", str(self.run_dir)]])

    def test_stop_refuses_an_unqualified_stop(self):
        with self.assertRaises(RuntimeError):
            self.fidelity.stop(None)
        self.assertEqual(self.calls(), [])

    def test_move_passes_the_explicit_session(self):
        self.fidelity.move(900, 600, 1, self.run_dir)
        self.assertEqual(self.calls(),
                         [["move", "900", "600", "1", "--session", str(self.run_dir)]])

    def test_run_measure_stops_the_session_when_measurement_fails(self):
        stopped = []
        original_start, original_stop, original_measure = (
            self.fidelity.start, self.fidelity.stop, self.fidelity.measure)
        self.fidelity.start = lambda *a, **k: self.run_dir
        self.fidelity.stop = stopped.append

        def boom(run_dir):
            raise RuntimeError("measure boom")

        self.fidelity.measure = boom
        try:
            with self.assertRaises(RuntimeError):
                self.fidelity.run_measure(True, "slots-measure")
        finally:
            self.fidelity.start = original_start
            self.fidelity.stop = original_stop
            self.fidelity.measure = original_measure
        self.assertEqual(stopped, [self.run_dir])

    def test_run_pacing_stops_the_session_it_started(self):
        summary = self.fidelity.run_pacing(True)
        self.assertEqual(summary.get("warm_p50_interval_ms"), "8.5")
        self.assertIn(["stop", "--session", str(self.run_dir)], self.calls())

    def test_run_pacing_source_guarantees_stop_in_finally(self):
        segment = read_script("vsession-fidelity.py").split(
            "def run_pacing", 1)[1].split("def fmt_stage", 1)[0]
        self.assertIn("try:", segment)
        self.assertIn("finally:", segment)
        self.assertIn("stop(run_dir)", segment)


if __name__ == "__main__":
    unittest.main()
