#!/usr/bin/env python3
"""Peer-tie tests with a fake ctl and a fake repo-owned peer.

They prove the tie check runs through the batch protocol, waits on readable state, refuses a
peer it did not start, and ends the exact peer pid it did start.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
TIE = ROOT / "scripts/vsession-peer-tie.py"
FAKE = Path(__file__).resolve().parent / "fake_vsessionctl.py"

PLIST = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{bundle}</string>
<key>CFBundleExecutable</key><string>{executable}</string>
</dict></plist>"""

PEER = """#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path
out = sys.argv[sys.argv.index("--peer-out") + 1]
base = Path(os.environ["HOME"]) / "Library/Caches/glance-vsession"
base.mkdir(parents=True, exist_ok=True)
(base / "peer.pid").write_text(str(os.getpid()))
Path(out).write_text(json.dumps({"ok": True, "pid": os.getpid(),
    "bundle": "com.heyimteee.glance.dev.peer", "window": 55,
    "frame": [40, 40, 800, 560], "screen_height": 1169}))
while True:
    time.sleep(1)
"""


def build_case(directory):
    home = Path(directory) / "home"
    bin_dir = Path(directory) / "bin"
    app = home / "dev/glance-v13/t84/dist/Glance.app"
    peer = home / "dev/glance-v13/tools/vsession/peer/dist/GlancePeer.app"
    for path in (home, bin_dir, app / "Contents/MacOS", peer / "Contents/MacOS"):
        path.mkdir(parents=True, exist_ok=True)
    ctl = bin_dir / "vsessionctl"
    shutil.copy(FAKE, ctl)
    ctl.chmod(0o755)
    (app / "Contents/Info.plist").write_text(PLIST.format(
        bundle="com.heyimteee.glance.dev", executable="Glance"))
    (app / "Contents/MacOS/Glance").write_text("#!/bin/sh\nexit 0\n")
    (app / "Contents/MacOS/Glance").chmod(0o755)
    (peer / "Contents/Info.plist").write_text(PLIST.format(
        bundle="com.heyimteee.glance.dev.peer", executable="GlancePeer"))
    (peer / "Contents/MacOS/GlancePeer").write_text(PEER)
    (peer / "Contents/MacOS/GlancePeer").chmod(0o755)
    return home, ctl, app, peer


def run_tie(home, ctl, app, peer, extra_env=None):
    env = dict(os.environ)
    env.update({"HOME": str(home), "VSESSION_CTL": str(ctl),
                "VSESSION_FIXED": str(app), "GLANCE_PEER_APP": str(peer)})
    env.update(extra_env or {})
    return subprocess.run([sys.executable, str(TIE), "--user-approved-away", "test"],
                          capture_output=True, text=True, timeout=90, env=env)


class PeerTieTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="peer-tie-test-")
        self.home, self.ctl, self.app, self.peer = build_case(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()

    def peer_pid_path(self):
        return self.home / "Library/Caches/glance-vsession/peer.pid"

    def test_tie_passes_and_ends_the_exact_peer_pid(self):
        result = run_tie(self.home, self.ctl, self.app, self.peer)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("PEER_TIE PASS", result.stdout)
        pid = int(self.peer_pid_path().read_text())
        with self.assertRaises(OSError):
            os.kill(pid, 0)

    def test_an_unknown_running_peer_is_refused_and_left_alone(self):
        sleeper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
        self.addCleanup(lambda: (sleeper.kill(), sleeper.wait()))
        self.peer_pid_path().parent.mkdir(parents=True, exist_ok=True)
        self.peer_pid_path().write_text(str(sleeper.pid))
        result = run_tie(self.home, self.ctl, self.app, self.peer)
        self.assertEqual(result.returncode, 1)
        self.assertIn("peer already running", result.stderr)
        # The process this script did not start is still alive.
        os.kill(sleeper.pid, 0)
        self.assertIsNone(sleeper.poll())


if __name__ == "__main__":
    unittest.main()
