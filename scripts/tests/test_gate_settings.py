#!/usr/bin/env python3
"""Linux fixture for gate-settings.sh --quiet-done and exact-pid cleanup.

`open -W` is a recording stub that runs a fake app outside the script's process group. The test
proves the quiet wait is skipped only with --quiet-done, the app pid is published, and a TERM
ends that exact verified pid and its peer without touching a decoy whose command line shares the
app path or a process under /Applications.
"""
import json
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RECORDER = r"""record="${GLANCE_GATE_RECORD:?}"
{
    printf 'CMD\t%s' "$0"
    for arg in "$@"; do printf '\t%s' "$arg"; done
    printf '\n'
} >> "$record"
"""

APP = """\
#!/bin/sh
""" + RECORDER + """\
out=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --gate-out) out="$2"; shift 2 ;;
        *) shift ;;
    esac
done
printf 'GATE start pid=%s\\n' "$$" > "$out"
if [ "${GLANCE_FAKE_APP_MODE:-sleep}" = pass ]; then
    printf 'GATE PASS\\n' >> "$out"
    exit 0
fi
trap 'exit 0' TERM INT
while :; do sleep 1; done
"""

PEER = """\
#!/bin/sh
""" + RECORDER + """\
out=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --peer-out) out="$2"; shift 2 ;;
        *) shift ;;
    esac
done
printf '{"ok":true,"pid":%s}\\n' "$$" > "$out"
trap 'exit 0' TERM INT
while :; do sleep 1; done
"""

OPEN = """\
#!/bin/sh
app=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --env|--stdout|--stderr) shift 2 ;;
        --args) shift; set -- "$@"; break ;;
        -*) shift ;;
        *) app="$1"; shift ;;
    esac
done
exe=$(ls "$app/Contents/MacOS/"* | head -n 1)
"$exe" "$@" &
child=$!
wait "$child"
"""

detector = """\
#!/bin/sh
""" + RECORDER + """\
exit "${GLANCE_DETECT_RC:-0}"
"""


def write(path: Path, text: str, executable: bool = False):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    if executable:
        path.chmod(0o755)


def bundle(root: Path, relative: str, name: str, bundle_id: str, executable: str, executable_text: str):
    app = root / relative
    (app / "Contents/MacOS").mkdir(parents=True)
    (app / "Contents/Info.plist").write_bytes(
        plistlib.dumps(
            {
                "CFBundleIdentifier": bundle_id,
                "CFBundleExecutable": executable,
                "CFBundleName": name,
                "CFBundleDisplayName": name,
                "CFBundleIconFile": name,
            }
        )
    )
    write(app / "Contents/MacOS" / executable, executable_text, True)
    return app


def fixture(temp: Path):
    root = temp / "root"
    scripts = root / "scripts"
    scripts.mkdir(parents=True)
    shutil.copy2(ROOT / "scripts/gate-settings.sh", scripts / "gate-settings.sh")
    shutil.copy2(ROOT / "scripts/data-root.sh", scripts / "data-root.sh")
    shutil.copy2(ROOT / "scripts/evidence-archive.sh", scripts / "evidence-archive.sh")

    plist = temp / "stubs/PlistBuddy"
    write(
        plist,
        """#!/bin/sh
case "$2" in
    *CFBundleExecutable*) echo GlanceGate ;;
    *CFBundleIdentifier*) echo com.heyimteee.glance.dev.gate ;;
    *) echo 1 ;;
esac
""",
        True,
    )
    gate_text = (scripts / "gate-settings.sh").read_text(encoding="utf-8")
    (scripts / "gate-settings.sh").write_text(
        gate_text.replace("/usr/libexec/PlistBuddy", str(plist)), encoding="utf-8"
    )

    write(temp / "stubs/open", OPEN, True)
    write(temp / "stubs/uname", "#!/bin/sh\necho Darwin\n", True)
    write(
        temp / "stubs/pgrep",
        "#!/bin/sh\nexec /usr/bin/pgrep \"$@\"\n",
        True,
    )
    write(
        root / "tools/vsession/user-input/build/user-input-detect",
        detector,
        True,
    )
    write(
        root / "tools/vsession/user-input/build.sh",
        "#!/bin/sh\nexit 0\n",
        True,
    )
    app = bundle(
        root,
        "gate/GlanceGate.app",
        "GlanceGate",
        "com.heyimteee.glance.dev.gate",
        "GlanceGate",
        APP,
    )
    bundle(
        root,
        "tools/vsession/peer/dist/GlancePeer.app",
        "GlancePeer",
        "com.heyimteee.glance.dev.peer",
        "GlancePeer",
        PEER,
    )
    return root, app


def env_for(temp: Path, root: Path, app: Path, record: Path, out: Path, data: Path):
    env = dict(os.environ)
    env.update(
        {
            "HOME": str(temp / "home"),
            "PATH": f"{temp}/stubs:{env.get('PATH', '')}",
            "GLANCE_GATE_APP": str(app),
            "GLANCE_GATE_OUT": str(out),
            "GLANCE_GATE_APP_PID": str(temp / "app.pid"),
            "GLANCE_DATA_DIR": str(data),
            "GLANCE_GATE_RECORD": str(record),
        }
    )
    return env


def records(path: Path):
    if not path.is_file():
        return []
    return [
        line.split("\t")[1:]
        for line in path.read_text(encoding="utf-8", errors="ignore").splitlines()
        if line.startswith("CMD\t")
    ]


def wait_for_file(path: Path, timeout=10.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if path.is_file() and path.stat().st_size:
            return True
        time.sleep(0.05)
    return False


def alive(pid: int):
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


class GateSettingsTest(unittest.TestCase):
    def test_quiet_done_skips_the_wait_and_cleans_exact_pids(self):
        with tempfile.TemporaryDirectory() as tmp:
            temp = Path(tmp)
            root, app = fixture(temp)
            record = temp / "record.txt"
            out = temp / "gate.log"
            data = temp / "data"
            decoy_out = temp / "other.log"
            decoy_app = temp / "decoy/GlanceGate.app"
            shutil.copytree(app, decoy_app)
            protected_app = temp / "Applications/Glance.app"
            shutil.copytree(app, protected_app)
            decoy_log = temp / "decoy.log"
            decoy = subprocess.Popen(
                [str(decoy_app / "Contents/MacOS/GlanceGate"),
                 "--glance-harness=gate-settings", "--gate-out", str(decoy_out)],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            protected = subprocess.Popen(
                [str(protected_app / "Contents/MacOS/GlanceGate"),
                 "--glance-harness=gate-settings", "--gate-out", str(out)],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            try:
                script = root / "scripts/gate-settings.sh"
                process = subprocess.Popen(
                    ["bash", str(script), "--user-approved-away", "token",
                     "--quiet-done", "--idle-floor", "30"],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                    env=env_for(temp, root, app, record, out, data),
                )
                pid_file = temp / "app.pid"
                self.assertTrue(wait_for_file(pid_file), "gate-settings never published the app pid")
                app_pid = int(pid_file.read_text().strip())
                self.assertTrue(alive(app_pid))
                peer_pid = 0
                peer_json = data / "gate-peer.json"
                for _ in range(100):
                    if peer_json.is_file():
                        peer_pid = int(json.loads(peer_json.read_text())["pid"])
                        break
                    time.sleep(0.05)
                self.assertTrue(peer_pid)
                self.assertTrue(alive(peer_pid))

                process.terminate()
                process.wait(timeout=10)
                self.assertFalse(alive(app_pid), "the exact app pid was not ended")
                self.assertFalse(alive(peer_pid), "the peer pid was not ended")
                self.assertTrue(alive(decoy.pid), "a decoy with another --gate-out was ended")
                self.assertTrue(alive(protected.pid), "a process under /Applications was ended")
                self.assertFalse(pid_file.exists(), "a stale pid file was left behind")
                self.assertFalse(
                    any(record[0].endswith("user-input-detect") for record in records(record)),
                    "the quiet detector ran despite --quiet-done",
                )
            finally:
                for child in (decoy, protected):
                    child.terminate()
                    child.wait(timeout=5)

    def test_without_quiet_done_the_detector_runs_and_pass_still_works(self):
        with tempfile.TemporaryDirectory() as tmp:
            temp = Path(tmp)
            root, app = fixture(temp)
            record = temp / "record.txt"
            out = temp / "gate.log"
            data = temp / "data"
            env = env_for(temp, root, app, record, out, data)
            env["GLANCE_FAKE_APP_MODE"] = "pass"
            result = subprocess.run(
                ["bash", str(root / "scripts/gate-settings.sh"),
                 "--user-approved-away", "token", "--idle-floor", "600"],
                capture_output=True, text=True, check=False, env=env,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("gate-settings: PASS", result.stdout)
            self.assertTrue(
                any(record[0].endswith("user-input-detect") for record in records(record)),
                "the quiet detector must run without --quiet-done",
            )

    def test_idle_floor_below_30_is_refused_before_launch(self):
        with tempfile.TemporaryDirectory() as tmp:
            temp = Path(tmp)
            root, app = fixture(temp)
            result = subprocess.run(
                ["bash", str(root / "scripts/gate-settings.sh"),
                 "--user-approved-away", "token", "--quiet-done", "--idle-floor", "29"],
                capture_output=True, text=True, check=False,
                env=env_for(temp, root, app, temp / "record.txt", temp / "gate.log", temp / "data"),
            )
            self.assertEqual(result.returncode, 64, result.stderr)
            self.assertIn("30 s", result.stderr)
            self.assertFalse((temp / "record.txt").exists())


if __name__ == "__main__":
    unittest.main()
