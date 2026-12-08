#!/usr/bin/env python3
"""Tests for the strict GLANCE_PROOF checker (FAST-135 item 18)."""
import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/vsession-proof-check.py"
STAGES = ROOT / "scripts/glance-proof-stages.txt"


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def payload(run_id="run-1", app="a" * 64, runner="b" * 64, stages=None, **extra):
    stages = stages if stages is not None else [{"id": "gate.a", "key": "k1", "unix_ms": 1}]
    data = {
        "schema": 1,
        "run_id": run_id,
        "journal_sha256": "c" * 64,
        "app_sha256": app,
        "runner_sha256": runner,
        "lanes": 1,
        "slots": 1,
        "stages": stages,
        "count": len(stages),
    }
    data.update(extra)
    return data


class ProofCheckTest(unittest.TestCase):
    def run_check(self, text, stages, journal=b"journal\n", app="a" * 64, runner="b" * 64):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            proof = root / "proof.txt"
            proof.write_text(text, encoding="utf-8")
            stage_file = root / "stages.txt"
            stage_file.write_text("\n".join(stages) + "\n", encoding="utf-8")
            journal_dir = root / "journals"
            journal_dir.mkdir()
            (journal_dir / "run-1.jsonl").write_bytes(journal)
            (journal_dir / "run-2.jsonl").write_bytes(b"second\n")
            return subprocess.run(
                [
                    sys.executable, str(SCRIPT),
                    "--proof", str(proof),
                    "--stages", str(stage_file),
                    "--app-sha", app,
                    "--runner-sha", runner,
                    "--journal-dir", str(journal_dir),
                ],
                capture_output=True,
                text=True,
                check=False,
            )

    def good(self, **overrides):
        data = payload(**overrides)
        data["journal_sha256"] = sha(b"journal\n")
        return "GLANCE_PROOF " + json.dumps(data, separators=(",", ":")) + "\n"

    def test_valid_proof(self):
        result = self.run_check(self.good(), ["gate.a"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("PROOF_OK run=run-1 stages=1 lanes=1 slots=1", result.stdout)

    def test_echo_is_not_a_proof(self):
        result = self.run_check("hello\n", ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("GLANCE_PROOF", result.stderr)

    def test_old_human_proof_is_not_a_proof(self):
        result = self.run_check(
            "proved: 2 hidden stages from one complete fresh run run-1\n  gate.a run=run-1 stored at=1\n",
            ["gate.a"],
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("GLANCE_PROOF", result.stderr)

    def test_missing_soak_is_refused(self):
        result = self.run_check(self.good(), ["gate.a", "soak.chained-10"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing hidden stages", result.stderr)
        self.assertIn("soak.chained-10", result.stderr)

    def test_two_run_ids_are_refused(self):
        first = self.good()
        second = self.good(run_id="run-2")
        result = self.run_check(first + second, ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("exactly one GLANCE_PROOF", result.stderr)

    def test_wrong_app_is_refused(self):
        result = self.run_check(self.good(app="d" * 64), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("app_sha256", result.stderr)

    def test_wrong_runner_is_refused(self):
        result = self.run_check(self.good(runner="d" * 64), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("runner_sha256", result.stderr)

    def test_lanes_and_slots_must_be_one(self):
        data = payload(lanes=2)
        data["journal_sha256"] = sha(b"journal\n")
        result = self.run_check("GLANCE_PROOF " + json.dumps(data), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("lanes", result.stderr)
        data = payload(slots=4)
        data["journal_sha256"] = sha(b"journal\n")
        result = self.run_check("GLANCE_PROOF " + json.dumps(data), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("slots", result.stderr)

    def test_count_must_match(self):
        data = payload(count=2)
        data["journal_sha256"] = sha(b"journal\n")
        result = self.run_check("GLANCE_PROOF " + json.dumps(data), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("count", result.stderr)

    def test_unlisted_stage_is_refused(self):
        stages = [{"id": "gate.a", "key": "k1", "unix_ms": 1},
                  {"id": "gate.extra", "key": "k2", "unix_ms": 2}]
        result = self.run_check(self.good(stages=stages), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unlisted", result.stderr)

    def test_journal_must_match(self):
        data = payload()
        data["journal_sha256"] = "c" * 64
        result = self.run_check("GLANCE_PROOF " + json.dumps(data), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("journal_sha256", result.stderr)

    def test_committed_stage_list_includes_the_soak(self):
        ids = [
            line.strip() for line in STAGES.read_text(encoding="utf-8").splitlines()
            if line.strip() and not line.strip().startswith("#")
        ]
        self.assertIn("soak.chained-10", ids)
        self.assertEqual(len(ids), len(set(ids)))
        self.assertGreaterEqual(len(ids), 30)


if __name__ == "__main__":
    unittest.main()
