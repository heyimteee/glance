#!/usr/bin/env python3
"""Linux tests for `scripts/glance-release.sh` (#174).

The wrapper runs from a temporary root: `git` and the publish runner are recording
stubs on a private PATH/record file, the prepared directory is a fixture, and Downloads
is a temp dir. `--dry-run` must print the exact action list and execute no publish
command; every refusal must print zero ACTION lines and touch nothing.
"""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WRAPPER = ROOT / "scripts/glance-release.sh"
COMMIT = "a" * 40
BIN_SHA = "b" * 64
DMG_SHA = "c" * 64
VERSION = "v1.3.5"
DMG = "Glance-v1.3.5-arm64.dmg"
STEPS = ("prepare", "away", "check-release", "final", "package-dmg")

GIT_STUB = """\
#!/bin/sh
printf 'GIT' >> "$GLANCE_GIT_RECORD"
for arg in "$@"; do printf '\\t%s' "$arg" >> "$GLANCE_GIT_RECORD"; done
printf '\\n' >> "$GLANCE_GIT_RECORD"
case " $* " in
  *" rev-parse "*) cat "$GLANCE_GIT_HEAD_FILE" ;;
  *" status "*) cat "$GLANCE_GIT_STATUS_FILE" ;;
  *) exit 0 ;;
esac
"""

RUNNER_STUB = """\
#!/bin/sh
printf 'RUN' >> "$GLANCE_RUNNER_RECORD"
for arg in "$@"; do printf '\\t%s' "$arg" >> "$GLANCE_RUNNER_RECORD"; done
printf '\\n' >> "$GLANCE_RUNNER_RECORD"
exit 0
"""

EVIDENCE = """\
open_ms=812
first_frame_ms=640
memory_open_mb=28.0
close10_mb=24.4
graphics_mb=0.0
real_cursor_rounds=10
required_real_cursor_rounds=10
hidden_proof_run=run-123
release_date=2026-12-10
rune_rev=deadbeefcafe
"""


def write(path: Path, text: str, executable: bool = False):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    if executable:
        path.chmod(0o755)


class ReleaseFixture:
    def __init__(self, base: Path):
        self.base = base
        self.root = base / "root"
        self.prepared = base / "prepared"
        self.downloads = base / "downloads"
        self.git_record = base / "git.record"
        self.runner_record = base / "runner.record"
        self.head_file = base / "head.txt"
        self.status_file = base / "status.txt"
        self.runner = base / "runner.sh"

        write(self.root / "scripts/glance-release.sh", WRAPPER.read_text(encoding="utf-8"), True)
        write(base / "bin/git", GIT_STUB, True)
        write(self.runner, RUNNER_STUB, True)
        write(self.head_file, COMMIT + "\n")
        write(self.status_file, "")
        self.downloads.mkdir(parents=True, exist_ok=True)

        for step in STEPS:
            write(self.prepared / f"{step}.passed", "")
        write(self.prepared / "certified-commit.txt", COMMIT + "\n")
        write(self.prepared / "binary.sha256", BIN_SHA + "\n")
        write(self.prepared / "certified-binary.sha256", BIN_SHA + "\n")
        write(self.prepared / "dmg-embedded-binary.sha256", BIN_SHA + "\n")
        write(self.prepared / "dmg.sha256", DMG_SHA + "\n")
        write(self.prepared / "evidence.env", EVIDENCE)
        write(self.prepared / DMG, "fake dmg bytes\n")
        write(
            self.prepared / "tag-message.txt",
            f"Glance {VERSION}\n\nGate commit: {COMMIT}\nDMG SHA-256: {DMG_SHA}\n",
        )
        write(
            self.prepared / "release-notes.txt",
            f"dmg_sha256={DMG_SHA}\nbinary_sha256={BIN_SHA}\n",
        )

    def env(self, **extra):
        env = dict(os.environ)
        env["PATH"] = f"{self.base / 'bin'}:{env['PATH']}"
        env["GLANCE_GIT_RECORD"] = str(self.git_record)
        env["GLANCE_RUNNER_RECORD"] = str(self.runner_record)
        env["GLANCE_GIT_HEAD_FILE"] = str(self.head_file)
        env["GLANCE_GIT_STATUS_FILE"] = str(self.status_file)
        env.pop("GLANCE_RELEASE_ALLOW_PUBLISH", None)
        env.pop("GLANCE_RELEASE_RUNNER", None)
        env.update(extra)
        return env

    def run(self, *args, **env_extra):
        return subprocess.run(
            [str(self.root / "scripts/glance-release.sh"), *args],
            capture_output=True,
            text=True,
            env=self.env(**env_extra),
            timeout=30,
        )

    def dry_run(self, version=VERSION):
        return self.run(
            "--version", version,
            "--prepared-dir", str(self.prepared),
            "--downloads-dir", str(self.downloads),
            "--dry-run",
        )

    def actions(self, result):
        return [line for line in result.stdout.splitlines() if line.startswith("ACTION ")]

    def expected_actions(self):
        return [
            f"ACTION 1 git tag -a {VERSION} -F {self.prepared}/tag-message.txt",
            f"ACTION 2 git push origin {VERSION}",
            f"ACTION 3 cp {self.prepared}/{DMG} {self.downloads}/{DMG}",
            f'ACTION 4 write {self.downloads}/{DMG}.sha256 content="{DMG_SHA}  {DMG}"',
        ]

    def git_calls(self):
        if not self.git_record.is_file():
            return []
        return [line.split("\t") for line in self.git_record.read_text().splitlines() if line]

    def runner_calls(self):
        if not self.runner_record.is_file():
            return []
        return [line.split("\t") for line in self.runner_record.read_text().splitlines() if line]

    def downloads_entries(self):
        return sorted(p.name for p in self.downloads.iterdir())


class GlanceReleaseTest(unittest.TestCase):
    def fixture(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return ReleaseFixture(Path(tmp.name))

    def assert_refused(self, fx, result):
        self.assertEqual(result.returncode, 64, (result.stdout, result.stderr))
        self.assertEqual(fx.actions(result), [])
        self.assertEqual(fx.runner_calls(), [])
        self.assertNotIn("tag", [call[2] if len(call) > 2 else "" for call in fx.git_calls()])

    def test_dry_run_prints_exact_actions_and_executes_no_publish(self):
        fx = self.fixture()
        result = fx.dry_run()
        self.assertEqual(result.returncode, 0, (result.stdout, result.stderr))
        self.assertEqual(fx.actions(result), fx.expected_actions())
        self.assertEqual(fx.runner_calls(), [])
        # git ran only for the read-only guards: no tag, no push.
        joined = [" ".join(call) for call in fx.git_calls()]
        self.assertTrue(any("rev-parse" in line for line in joined), joined)
        self.assertTrue(any("status" in line for line in joined), joined)
        self.assertFalse(any("tag" in line or "push" in line for line in joined), joined)
        self.assertEqual(fx.downloads_entries(), [])

    def test_dry_run_bare_version_names_the_same_actions(self):
        fx = self.fixture()
        result = fx.dry_run(version="1.3.5")
        self.assertEqual(result.returncode, 0, (result.stdout, result.stderr))
        self.assertEqual(fx.actions(result), fx.expected_actions())

    def test_missing_prior_step_marker_is_refused(self):
        for step in STEPS:
            with self.subTest(step=step):
                fx = self.fixture()
                (fx.prepared / f"{step}.passed").unlink()
                self.assert_refused(fx, fx.dry_run())
                self.assertEqual(fx.downloads_entries(), [])

    def test_dirty_tree_is_refused(self):
        fx = self.fixture()
        write(fx.status_file, " M crates/glance-gate/src/lib.rs\n")
        self.assert_refused(fx, fx.dry_run())

    def test_head_mismatch_is_refused(self):
        fx = self.fixture()
        write(fx.head_file, "b" * 40 + "\n")
        self.assert_refused(fx, fx.dry_run())

    def test_git_failure_is_refused(self):
        fx = self.fixture()
        fx.head_file.unlink()
        self.assert_refused(fx, fx.dry_run())

    def test_any_sha_mismatch_is_refused(self):
        for name in ("binary.sha256", "certified-binary.sha256", "dmg-embedded-binary.sha256"):
            with self.subTest(name=name):
                fx = self.fixture()
                write(fx.prepared / name, "d" * 64 + "\n")
                self.assert_refused(fx, fx.dry_run())

    def test_malformed_sha_is_refused(self):
        fx = self.fixture()
        write(fx.prepared / "dmg.sha256", "short\n")
        self.assert_refused(fx, fx.dry_run())

    def test_missing_metric_is_refused(self):
        for key in ("open_ms", "graphics_mb", "hidden_proof_run", "release_date"):
            with self.subTest(key=key):
                fx = self.fixture()
                lines = [l for l in fx.prepared.joinpath("evidence.env").read_text().splitlines()
                         if not l.startswith(key + "=")]
                write(fx.prepared / "evidence.env", "\n".join(lines) + "\n")
                self.assert_refused(fx, fx.dry_run())

    def test_rounds_below_required_is_refused(self):
        fx = self.fixture()
        text = fx.prepared.joinpath("evidence.env").read_text().replace(
            "\nreal_cursor_rounds=10\n", "\nreal_cursor_rounds=9\n")
        write(fx.prepared / "evidence.env", text)
        self.assert_refused(fx, fx.dry_run())

    def test_required_rounds_below_three_is_refused(self):
        fx = self.fixture()
        text = fx.prepared.joinpath("evidence.env").read_text().replace(
            "real_cursor_rounds=10\nrequired_real_cursor_rounds=10",
            "real_cursor_rounds=2\nrequired_real_cursor_rounds=2")
        write(fx.prepared / "evidence.env", text)
        self.assert_refused(fx, fx.dry_run())

    def test_unknown_evidence_key_is_refused(self):
        fx = self.fixture()
        with fx.prepared.joinpath("evidence.env").open("a") as fh:
            fh.write("surprise_metric=1\n")
        self.assert_refused(fx, fx.dry_run())

    def test_missing_dmg_is_refused(self):
        fx = self.fixture()
        (fx.prepared / DMG).unlink()
        self.assert_refused(fx, fx.dry_run())

    def test_tag_message_without_the_dmg_sha_is_refused(self):
        fx = self.fixture()
        write(fx.prepared / "tag-message.txt", f"Glance {VERSION}\nGate commit: {COMMIT}\n")
        self.assert_refused(fx, fx.dry_run())

    def test_existing_downloads_dmg_is_never_overwritten(self):
        fx = self.fixture()
        write(fx.downloads / DMG, "user file\n")
        self.assert_refused(fx, fx.dry_run())
        self.assertEqual((fx.downloads / DMG).read_text(), "user file\n")
        self.assertEqual(fx.downloads_entries(), [DMG])

    def test_existing_downloads_sha256_is_never_overwritten(self):
        fx = self.fixture()
        write(fx.downloads / f"{DMG}.sha256", "user file\n")
        self.assert_refused(fx, fx.dry_run())
        self.assertEqual(fx.downloads_entries(), [f"{DMG}.sha256"])

    def test_invalid_version_is_refused(self):
        fx = self.fixture()
        self.assert_refused(fx, fx.dry_run(version="v1.3"))

    def test_missing_arguments_are_refused(self):
        fx = self.fixture()
        result = fx.run("--version", VERSION, "--dry-run")
        self.assertEqual(result.returncode, 64, (result.stdout, result.stderr))
        self.assertEqual(fx.actions(result), [])

    def test_publish_without_allow_env_is_refused(self):
        fx = self.fixture()
        result = fx.run(
            "--version", VERSION,
            "--prepared-dir", str(fx.prepared),
            "--downloads-dir", str(fx.downloads),
            GLANCE_RELEASE_RUNNER=str(fx.runner),
        )
        self.assert_refused(fx, result)
        self.assertEqual(fx.downloads_entries(), [])

    def test_publish_with_runner_executes_exact_commands(self):
        fx = self.fixture()
        result = fx.run(
            "--version", VERSION,
            "--prepared-dir", str(fx.prepared),
            "--downloads-dir", str(fx.downloads),
            GLANCE_RELEASE_RUNNER=str(fx.runner),
            GLANCE_RELEASE_ALLOW_PUBLISH="1",
        )
        self.assertEqual(result.returncode, 0, (result.stdout, result.stderr))
        self.assertEqual(fx.actions(result), fx.expected_actions())
        self.assertEqual(
            fx.runner_calls(),
            [
                ["RUN", "git", "-C", str(fx.root), "tag", "-a", VERSION,
                 "-F", str(fx.prepared / "tag-message.txt")],
                ["RUN", "git", "-C", str(fx.root), "push", "origin", VERSION],
                ["RUN", "cp", str(fx.prepared / DMG), str(fx.downloads / DMG)],
            ],
        )
        # The runner stubbed `cp`, so no DMG landed; the wrapper's own sidecar write did.
        self.assertEqual(fx.downloads_entries(), [f"{DMG}.sha256"])
        self.assertEqual(
            (fx.downloads / f"{DMG}.sha256").read_text(),
            f"{DMG_SHA}  {DMG}\n",
        )


if __name__ == "__main__":
    unittest.main()
