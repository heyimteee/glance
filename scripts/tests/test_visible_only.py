#!/usr/bin/env python3
"""Linux fixture for `verify-release-gate.sh --final --visible-only`.

The real script runs from a temporary root whose macOS-only commands are recording stubs. The
fake app prints the same GATE lines the real release-gate harness prints, so the test observes
which stages the script starts: no hidden gate and no soak may run, the visible memory stage
must run, and a failed proof must start nothing visible.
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
    ):
        destination = root / source
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / source, destination)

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
    stub(scripts / "vsession-soak.sh")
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
        "#!/bin/sh\n"
        + RECORDER
        + 'if [ "${GLANCE_GATE_PROOF_RC:-0}" -ne 0 ]; then echo "missing stage soak.chained-10" >&2; exit "${GLANCE_GATE_PROOF_RC}"; fi\n'
        + "printf 'stage hidden.gate run run-proof-1 at 1766000000000\\n'\n"
        + "printf 'stage soak.chained-10 run run-proof-1 at 1766000000000\\n'\n"
        + "exit 0\n",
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


def run(temp: Path, extra_env=None, args=None):
    root, release, fixed, prod, fake_gate = fixture(temp)
    record = temp / "record.txt"
    evidence = temp / "evidence"
    env = dict(os.environ)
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
            self.assertIn("run-proof-1", result.stdout)
            self.assertFalse(
                any("vsession-mac-gate.sh" in command[0] for command in record),
                record,
            )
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
            self.assertTrue(
                any("proved" in command and str(fixed) in command for command in record)
            )
            runs = app_runs(record)
            self.assertEqual(len(runs), 1, runs)
            self.assertIn("--glance-harness=release-gate", runs[0])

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


if __name__ == "__main__":
    unittest.main()
