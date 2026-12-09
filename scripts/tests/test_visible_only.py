#!/usr/bin/env python3
"""Linux fixture for `verify-release-gate.sh` (visible-only and plain hidden).

The real script runs from a temporary root whose macOS-only commands are recording stubs. The
fake app prints the same GATE lines the real release-gate harness prints, so the test observes
which stages the script starts: no hidden gate and no soak may run, the visible memory stage
must run, and a failed proof must start nothing visible. The hidden fixture records the
environment `vsession-mac-gate.sh` receives: the release gate must resolve the three canary
apps it requires, and `--final --visible-only` must receive none of them.
"""
import hashlib
import json
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VERIFY = Path(os.environ.get("GLANCE_VERIFY_SCRIPT", ROOT / "scripts/verify-release-gate.sh"))
CANARY_ENV = ("VSESSION_CANARY027", "VSESSION_PRE076", "VSESSION_CANARY_ACT")

sys.path.insert(0, str(Path(__file__).resolve().parent))
import journal_fixture as jf  # noqa: E402
RECORDER = r"""record="${GLANCE_GATE_RECORD:?}"
{
    printf 'CMD\t%s' "$0"
    for arg in "$@"; do printf '\t%s' "$arg"; done
    printf '\n'
    env | sort | while IFS='=' read -r key value; do
        case "$key" in
            VSESSION_*|GLANCE_*) printf 'ENV\t%s\t%s\n' "$key" "$value" ;;
        esac
    done
} >> "$record"
"""

GATE_LOG = """\
GATE_MODE mode=final certified=true
GATE_FOCUS stage=start front=com.test.front active=false
GATE_CURSOR stage=start x=10 y=20
GATE_FOCUS_SUMMARY unchanged=true stages=8
GATE_KEYS forwarded=0 suppressed=3 unchanged=true
GATE_HOTKEYS forwarded=0 suppressed=2 registered=false unchanged=true
GATE_SETTLE stage=compact_music at=14 settled=true
GATE_SETTLE stage=expanded at=14 settled=true
GATE_SETTLE stage=settings_open at=14 settled=true
GATE_SETTLE stage=settings_open_warm at=14 settled=true
GATE_HOST_BASELINE host=fixture deep=10 warm=12
GATE_COMPACT_PLAYING presents=0 wakes=0 seconds=1 synth_bars=3 compact=true visible=true idle_cpu_pct=0.00 footprint_mb=20 ok=true timer=true
GATE_COMPACT_TIMER stage=compact_cleared armed=false
GATE_COMPACT_TIMER stage=deep_dormant_pre_settings armed=false
GATE_COMPACT_TIMER stage=settings_closed armed=false
GATE_COMPACT_TIMER stage=post_churn_deep_dormant armed=false
GATE_SETTINGS_SETTLED stage=settings_open pending_timer=false
GATE_SETTINGS_DISPLAY displayed_mb=20
GATE_SETTINGS_HOST stage=settings_closed closed=true close_count=1 close_delta=1 slot_open=false host=released
GATE_SETTINGS_HOST stage=settings_closed_warm closed=true close_count=2 close_delta=1 slot_open=false host=released
GATE_SETTINGS_RAPID_REOPEN passed=true opens=1
GATE_SUMMARY passed=true certified=true mode=final settings_host_released=true
GATE_MODE mode=functional certified=false
GATE_SUMMARY passed=true certified=false mode=functional settings_host_released=true
"""

APP = """\
#!/bin/sh
""" + RECORDER + """\
# CAShapeLayer makeFirstResponder:
cat <<'GATE_LOG'
""" + GATE_LOG + """\
GATE_LOG
exit 0
"""


def write(path: Path, text: str, executable: bool = False):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    if executable:
        path.chmod(0o755)


def stub(path: Path, body: str = ""):
    write(path, "#!/bin/sh\n" + RECORDER + body + "\nexit 0\n", True)


def bundle(root: Path, name: str, bundle_id: str, executable_text: str):
    app = root / "dist" / f"{name}.app"
    (app / "Contents/MacOS").mkdir(parents=True)
    (app / "Contents/Resources").mkdir(parents=True)
    plist = {
        "CFBundleIdentifier": bundle_id,
        "CFBundleName": name,
        "CFBundleDisplayName": name,
        "CFBundleExecutable": name,
        "CFBundleIconFile": name,
        "CFBundleShortVersionString": "1.3.5",
    }
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps(plist))
    write(app / "Contents/MacOS" / name, executable_text, True)
    write(app / "Contents/Resources/GlanceCommit", "69c2c3a\n")
    return app


def records(path: Path):
    if not path.is_file():
        return []
    out = []
    for line in path.read_text(encoding="utf-8", errors="ignore").splitlines():
        if line.startswith("CMD\t"):
            out.append(line.split("\t")[1:])
    return out


def recorded_environment(path: Path):
    """Every `ENV key=value` line, in order, as `(command, key, value)`."""
    if not path.is_file():
        return []
    out = []
    command = None
    for line in path.read_text(encoding="utf-8", errors="ignore").splitlines():
        if line.startswith("CMD\t"):
            command = line.split("\t")[1:]
        elif line.startswith("ENV\t") and command is not None:
            _, key, value = line.split("\t", 2)
            out.append((command, key, value))
    return out


def command_contains(record, *needles):
    return any(all(needle in arg for arg in record) for needle in needles)


def fixture(temp: Path):
    root = temp / "root"
    scripts = root / "scripts"
    scripts.mkdir(parents=True)
    for source in (
        "scripts/verify-release-gate.sh",
        "scripts/data-root.sh",
        "scripts/evidence-archive.sh",
        "scripts/evidence_archive.py",
        "scripts/vsession-app-identity.py",
        "scripts/vsession-proof-check.py",
        "scripts/glance-proof-stages.txt",
    ):
        destination = root / source
        destination.parent.mkdir(parents=True, exist_ok=True)
        source_path = VERIFY if source == "scripts/verify-release-gate.sh" else ROOT / source
        shutil.copy2(source_path, destination)

    plist = root / "stubs/PlistBuddy"
    write(
        plist,
        """#!/bin/sh
case "$2" in
    *CFBundleExecutable*)
        case "$3" in
            *"Glance Dev.app"*) echo "Glance Dev" ;;
            *) echo "Glance" ;;
        esac ;;
    *CFBundleIdentifier*)
        case "$3" in
            *GlanceProduction.app*) echo com.heyimteee.glance ;;
            *) echo com.heyimteee.glance.dev ;;
        esac ;;
    *) echo 1 ;;
esac
""",
        True,
    )
    gate_text = (root / "scripts/verify-release-gate.sh").read_text(encoding="utf-8")
    (root / "scripts/verify-release-gate.sh").write_text(
        gate_text.replace("/usr/libexec/PlistBuddy", str(plist)), encoding="utf-8"
    )

    stub(scripts / "check-regressions.sh")
    stub(
        scripts / "check-release.sh",
        'exit "${GLANCE_CHECK_RELEASE_RC:-0}"',
    )
    stub(scripts / "bundle-macos.sh")
    stub(scripts / "vsession-mac-gate.sh")
    stub(
        scripts / "vsession-soak.sh",
        'exit "${GLANCE_SOAK_RC:-0}"',
    )
    write(
        scripts / "vsession-load.py",
        """#!/usr/bin/env python3
import os, sys, time
args = sys.argv[1:]
out = args[args.index("--out") + 1]
stop = args[args.index("--stop-file") + 1]
while not os.path.exists(stop):
    time.sleep(0.05)
open(out, "a").close()
""",
        True,
    )
    write(
        root / "tools/vsession/build/vsessionctl",
        "#!/bin/sh\n"
        + RECORDER
        + """if [ "${1:-}" = "stop" ]; then
    [ -f "${GLANCE_GATE_CTL_PID:-/tmp/glance-gate-ctl.pid}" ] && kill "$(cat "${GLANCE_GATE_CTL_PID}")" 2>/dev/null || true
    exit 0
fi
run=$(mktemp -d "${TMPDIR:-/tmp}/glance-hidden-run.XXXXXX")
cat > "$run/app.log" <<'GATE_LOG'
"""
        + GATE_LOG
        + """GATE_LOG
sleep 0.5 &
pid=$!
printf '%s' "$pid" > "${GLANCE_GATE_CTL_PID:-/tmp/glance-gate-ctl.pid}"
printf '{"session":{"pid":%s,"runDir":"%s"}}\n' "$pid" "$run"
exit 0
""",
        True,
    )

    fake_gate = root / "stubs/glance-gate"
    write(
        fake_gate,
        """#!/usr/bin/env python3
import os, sys
record = os.environ["GLANCE_GATE_RECORD"]
with open(record, "a") as handle:
    handle.write("CMD\\t" + sys.argv[0] + "".join("\\t" + arg for arg in sys.argv[1:]) + "\\n")
rc = int(os.environ.get("GLANCE_GATE_PROOF_RC", "0"))
if rc:
    print("missing stage soak.chained-10", file=sys.stderr)
    sys.exit(rc)
text = os.environ.get("GLANCE_PROOF_TEXT")
if text is not None:
    sys.stdout.write(text)
    sys.exit(0)
with open(os.environ["GLANCE_PROOF_FIXTURE"]) as handle:
    print("GLANCE_PROOF " + handle.read().strip())
""",
        True,
    )
    write(
        root / "stubs/uname",
        "#!/bin/sh\nif [ \"${1:-}\" = \"-s\" ]; then echo Darwin; else echo Darwin; fi\n",
        True,
    )

    release = bundle(root, "Glance", "com.heyimteee.glance.dev", APP)
    fixed = bundle(root, "Glance Dev", "com.heyimteee.glance.dev", APP)
    prod = bundle(root, "GlanceProduction", "com.heyimteee.glance", APP)
    return root, release, fixed, prod, fake_gate


def stage_ids(root: Path):
    return [
        line.strip()
        for line in (root / "scripts/glance-proof-stages.txt").read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]


def journal_bytes(stages, run_id="run-proof-1"):
    events = [jf.run_started(run_id, stages)]
    for sequence, stage in enumerate(stages, 1):
        checks = None
        if stage.startswith("soak."):
            # The runner reads `SOAK ... invalid_user_runs=N` and writes this check;
            # a passing soak proof must carry it.
            checks = [
                {
                    "id": "soak.invalid-user-runs",
                    "ok": True,
                    "detail": {"invalid_user_runs": 0},
                }
            ]
        events.append(
            jf.stage_finished(
                run_id,
                stage,
                key="key-" + stage,
                sequence=sequence,
                repeats=10 if stage == "soak.chained-10" else 1,
                checks=checks,
            )
        )
    events.append(jf.run_finished(run_id))
    return jf.render(events).encode()


def proof_payload(root: Path, fixed: Path, fake_gate: Path, *, stages=None,
                  run_id="run-proof-1", journal=None, app_sha=None,
                  runner_sha=None, lanes=1, slots=1, count=None):
    if stages is None:
        stages = stage_ids(root)
    if journal is None:
        journal = journal_bytes(stages, run_id)
    payload = {
        "schema": 1,
        "run_id": run_id,
        "journal_sha256": hashlib.sha256(journal).hexdigest(),
        "app_sha256": app_sha or hashlib.sha256(
            (fixed / "Contents/MacOS/Glance Dev").read_bytes()
        ).hexdigest(),
        "runner_sha256": runner_sha or hashlib.sha256(fake_gate.read_bytes()).hexdigest(),
        "lanes": lanes,
        "slots": slots,
        "stages": [
            {"id": stage, "key": "key-" + stage, "run_id": run_id, "unix_ms": 1}
            for stage in stages
        ],
        "count": len(stages) if count is None else count,
    }
    return payload


def proof_line(payload):
    return "GLANCE_PROOF " + json.dumps(payload, separators=(",", ":")) + "\n"


def run(temp: Path, extra_env=None, args=None, *, stages=None, proof_text=None,
        journal=None, write_journal=True, app_sha=None, runner_sha=None,
        two_runs=False):
    root, release, fixed, prod, fake_gate = fixture(temp)
    record = temp / "record.txt"
    evidence = temp / "evidence"
    env = dict(os.environ)
    env.pop("GLANCE_GATE_STORE", None)
    env.pop("GLANCE_CANARY_ROOT", None)
    for name in CANARY_ENV:
        env.pop(name, None)
    env.update(
        {
            "HOME": str(temp / "home"),
            "PATH": f"{root}/stubs:{env.get('PATH', '')}",
            "GLANCE_APP_BIN": str(release / "Contents/MacOS/Glance"),
            "GLANCE_HIDDEN_DEV_APP": str(fixed),
            "GLANCE_PRODUCTION_APP": str(prod),
            "GLANCE_GATE_BIN": str(fake_gate),
            "GLANCE_GATE_RECORD": str(record),
            "GLANCE_EVIDENCE_ROOT": str(evidence),
            "GLANCE_GATE_PROOF_RC": "0",
            "GLANCE_GATE_CTL_PID": str(temp / "ctl.pid"),
            "GLANCE_CHECK_RELEASE_RC": "0",
        }
    )
    proving_stages = stages if stages is not None else stage_ids(root)
    if journal is None:
        journal = journal_bytes(proving_stages, "run-proof-1")
    journal_dir = root / "target/glance-gate"
    journal_dir.mkdir(parents=True)
    if write_journal:
        (journal_dir / "run-proof-1.jsonl").write_bytes(journal)
        (journal_dir / "run-2.jsonl").write_bytes(
            jf.render([jf.run_note("run-2")]).encode()
        )
    payload = proof_payload(
        root, fixed, fake_gate, stages=proving_stages, journal=journal,
        app_sha=app_sha, runner_sha=runner_sha,
    )
    proof = temp / "proof.json"
    proof.write_text(json.dumps(payload, separators=(",", ":")), encoding="utf-8")
    env["GLANCE_PROOF_FIXTURE"] = str(proof)
    if two_runs:
        second = proof_payload(
            root, fixed, fake_gate, stages=proving_stages, run_id="run-2",
            journal=journal_bytes(proving_stages, "run-2"),
            app_sha=app_sha, runner_sha=runner_sha,
        )
        env["GLANCE_PROOF_TEXT"] = proof_line(payload) + proof_line(second)
    elif proof_text is not None:
        env["GLANCE_PROOF_TEXT"] = proof_text
    env.update(extra_env or {})
    if args is None:
        args = ["--final", "--visible-only", "--user-approved-away", "token"]
    result = subprocess.run(
        ["bash", str(root / "scripts/verify-release-gate.sh"), *args],
        capture_output=True,
        text=True,
        cwd=str(root),
        env=env,
        check=False,
    )
    return result, records(record), fixed


def app_runs(record):
    return [
        command
        for command in record
        if any(arg.endswith("Contents/MacOS/Glance") for arg in command)
    ]


class VisibleOnlyTest(unittest.TestCase):
    def test_visible_only_starts_the_visible_stage_and_no_hidden_stage(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, fixed = run(Path(tmp))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("RELEASE GATE PASSED", result.stdout)
            self.assertIn("HIDDEN TIER PROVED", result.stdout)
            self.assertIn("PROOF_OK run=run-proof-1", result.stdout)
            self.assertFalse(
                any("vsession-mac-gate.sh" in command[0] for command in record),
                record,
            )
            # The canary resolution belongs to the hidden tier only: a visible-only run that
            # proves stored verdicts must not carry a canary app or export a canary root.
            leaked = [
                (key, value)
                for _command, key, value in recorded_environment(Path(tmp) / "record.txt")
                if key.startswith("VSESSION_CANARY") or key == "GLANCE_CANARY_ROOT"
            ]
            self.assertEqual(leaked, [], leaked)
            self.assertFalse(
                any("vsession-soak.sh" in command[0] for command in record),
                record,
            )
            self.assertTrue(
                any("check-release.sh" in command[0] for command in record), record
            )
            check_call = next(
                command for command in record if "check-release.sh" in command[0]
            )
            self.assertIn("--require-live-app", check_call)
            fixed_bin = fixed / "Contents/MacOS/Glance Dev"
            expected_sha = hashlib.sha256(fixed_bin.read_bytes()).hexdigest()
            self.assertIn(expected_sha, check_call)
            identity = json.loads(
                Path("/tmp/opencode/glance-proved-app-identity.json").read_text()
            )
            self.assertTrue(identity["passed"])
            self.assertEqual(identity["pair"], "dev-dev")
            proved = next(
                command for command in record if "proved" in command and str(fixed) in command
            )
            self.assertIn("--root", proved)
            self.assertIn("--expect-runner", proved)
            runs = app_runs(record)
            self.assertEqual(len(runs), 1, runs)
            self.assertIn("--glance-harness=release-gate", runs[0])

    def test_echo_is_not_a_proof(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(Path(tmp), {"GLANCE_GATE_BIN": "/bin/echo"})
            self.assertEqual(result.returncode, 67, result.stderr)
            self.assertIn("nothing visible was started", result.stderr)
            self.assertEqual(app_runs(record), [])

    def test_old_human_proof_is_not_a_proof(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(
                Path(tmp), proof_text="proved: 2 hidden stages from one complete fresh run x\n"
            )
            self.assertEqual(result.returncode, 67, result.stderr)
            self.assertEqual(app_runs(record), [])

    def test_missing_soak_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            stages = [stage for stage in stage_ids(ROOT) if stage != "soak.chained-10"]
            result, record, _fixed = run(Path(tmp), stages=stages)
            self.assertEqual(result.returncode, 67, result.stderr)
            self.assertIn("missing hidden stages", result.stderr)
            self.assertIn("soak.chained-10", result.stderr)
            self.assertEqual(app_runs(record), [])

    def test_two_proof_lines_are_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(Path(tmp), two_runs=True)
            self.assertEqual(result.returncode, 67, result.stderr)
            self.assertIn("exactly one GLANCE_PROOF", result.stderr)
            self.assertEqual(app_runs(record), [])

    def test_a_proof_for_another_app_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(Path(tmp), app_sha="d" * 64)
            self.assertEqual(result.returncode, 67, result.stderr)
            self.assertIn("app_sha256", result.stderr)
            self.assertEqual(app_runs(record), [])

    def test_stop_after_proof_exits_70_and_starts_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(
                Path(tmp),
                args=["--final", "--visible-only", "--stop-after-proof",
                      "--user-approved-away", "token"],
            )
            self.assertEqual(result.returncode, 70, result.stderr)
            self.assertIn("STOPPED AFTER PROOF", result.stdout)
            self.assertIn("PROOF_OK", result.stdout)
            self.assertEqual(app_runs(record), [])

    def test_stop_after_proof_is_only_valid_with_visible_only_final(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(
                Path(tmp),
                args=["--final", "--stop-after-proof", "--user-approved-away", "token"],
            )
            self.assertEqual(result.returncode, 2, result.stderr)
            self.assertIn("--stop-after-proof", result.stderr)
            self.assertEqual(record, [])

    def test_stop_after_proof_still_fails_a_bad_proof(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(
                Path(tmp),
                {"GLANCE_GATE_PROOF_RC": "1"},
                args=["--final", "--visible-only", "--stop-after-proof",
                      "--user-approved-away", "token"],
            )
            self.assertEqual(result.returncode, 67, result.stderr)
            self.assertEqual(app_runs(record), [])

    def test_a_failing_proof_starts_nothing_visible(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(
                Path(tmp), {"GLANCE_GATE_PROOF_RC": "1"}
            )
            self.assertEqual(result.returncode, 67, result.stderr)
            self.assertIn("nothing visible was started", result.stderr)
            self.assertEqual(app_runs(record), [])
            self.assertFalse(
                any("vsession-mac-gate.sh" in command[0] for command in record)
            )

    def test_a_missing_gate_binary_is_refused_before_anything(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(Path(tmp), {"GLANCE_GATE_BIN": ""})
            self.assertEqual(result.returncode, 64, result.stderr)
            self.assertIn("GLANCE_GATE_BIN", result.stderr)
            self.assertEqual(app_runs(record), [])
            self.assertEqual(record, [])

    def test_a_changed_record_app_is_refused_before_the_proof(self):
        with tempfile.TemporaryDirectory() as tmp:
            result, record, _fixed = run(
                Path(tmp), {"GLANCE_CHECK_RELEASE_RC": "65"}
            )
            self.assertEqual(result.returncode, 65, result.stderr)
            self.assertIn("calibration required", result.stderr)
            self.assertFalse(
                any("proved" in command for command in record), record
            )
            self.assertEqual(app_runs(record), [])


class HiddenCanaryEnvTest(unittest.TestCase):
    """MUST-1: a plain hidden run resolves the three canaries the Mac gate requires.

    `vsession-mac-gate.sh` keeps its hard `:?` requirements; `verify-release-gate.sh` is the one
    place that turns a single `GLANCE_CANARY_ROOT` into the three paths it exports. The gate stub
    is the recording `vsession-mac-gate.sh`, and the soak stub fails so the run stops right after
    the hidden gate, before any Mac-only memory stage.
    """

    def run_hidden(self, temp: Path, extra_env=None):
        root, release, fixed, prod, _fake_gate = fixture(temp)
        record = temp / "record.txt"
        env = dict(os.environ)
        env.pop("GLANCE_GATE_STORE", None)
        for name in CANARY_ENV:
            env.pop(name, None)
        env.update(
            {
                "HOME": str(temp / "home"),
                "PATH": f"{root}/stubs:{env.get('PATH', '')}",
                "GLANCE_APP_BIN": str(release / "Contents/MacOS/Glance"),
                "GLANCE_HIDDEN_DEV_APP": str(fixed),
                "GLANCE_PRODUCTION_APP": str(prod),
                "GLANCE_GATE_RECORD": str(record),
                "GLANCE_EVIDENCE_ROOT": str(temp / "evidence"),
                "GLANCE_SOAK_RC": "1",
                "GLANCE_CANARY_ROOT": str(temp / "canaries"),
            }
        )
        env.update(extra_env or {})
        result = subprocess.run(
            ["bash", str(root / "scripts/verify-release-gate.sh"), "--hidden"],
            capture_output=True,
            text=True,
            cwd=str(root),
            env=env,
            check=False,
        )
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        entries = recorded_environment(record)
        gate = next(
            (
                command
                for command, _key, _value in entries
                if "vsession-mac-gate.sh" in command[0]
            ),
            None,
        )
        self.assertIsNotNone(gate, result.stdout + result.stderr)
        environment = {
            key: value for command, key, value in entries if command == gate
        }
        return environment

    def test_a_hidden_run_derives_the_three_canaries_from_one_root(self):
        with tempfile.TemporaryDirectory() as tmp:
            environment = self.run_hidden(Path(tmp))
            canaries = Path(tmp) / "canaries"
            self.assertEqual(
                environment.get("GLANCE_CANARY_ROOT"), str(canaries), environment
            )
            self.assertEqual(
                environment.get("VSESSION_CANARY027"),
                str(canaries / "canary027/dist/GlanceCanary027.app"),
                environment,
            )
            self.assertEqual(
                environment.get("VSESSION_PRE076"),
                str(canaries / "e2e-pre076/dist/GlanceE2EPre076.app"),
                environment,
            )
            self.assertEqual(
                environment.get("VSESSION_CANARY_ACT"),
                str(canaries / "t85-canary-activation/GlanceActivationCanary.app"),
                environment,
            )

    def test_an_explicit_canary_override_is_passed_through(self):
        with tempfile.TemporaryDirectory() as tmp:
            custom = Path(tmp) / "custom"
            overrides = {
                "VSESSION_CANARY027": str(custom / "027.app"),
                "VSESSION_PRE076": str(custom / "076.app"),
                "VSESSION_CANARY_ACT": str(custom / "act.app"),
            }
            environment = self.run_hidden(Path(tmp), overrides)
            for name, value in overrides.items():
                self.assertEqual(environment.get(name), value, environment)
            # The root is still resolved once; explicit apps do not move it.
            self.assertEqual(
                environment.get("GLANCE_CANARY_ROOT"),
                str(Path(tmp) / "canaries"),
                environment,
            )


if __name__ == "__main__":
    unittest.main()
