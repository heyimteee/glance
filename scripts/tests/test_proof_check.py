#!/usr/bin/env python3
"""Tests for the strict GLANCE_PROOF checker (FAST-135 item 18).

The proof line is only a summary: every field it claims must be re-derived from the
proving journal (and, when present, the store) before the checker accepts it.
"""
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/vsession-proof-check.py"
STAGES = ROOT / "scripts/glance-proof-stages.txt"

sys.path.insert(0, str(Path(__file__).resolve().parent))
import journal_fixture as jf  # noqa: E402


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def default_stages(run_id="run-1"):
    return [{"id": "gate.a", "key": "k1", "run_id": run_id, "unix_ms": 1}]


def payload(run_id="run-1", app="a" * 64, runner="b" * 64, stages=None, journal=None,
            **extra):
    stages = default_stages(run_id) if stages is None else stages
    if journal is None:
        events = [jf.run_started(run_id, [stage["id"] for stage in stages])]
        for sequence, stage in enumerate(stages, 1):
            events.append(
                jf.stage_finished(run_id, stage["id"], key=stage["key"], sequence=sequence)
            )
        events.append(jf.run_finished(run_id))
        journal = jf.render(events)
    data = {
        "schema": 1,
        "run_id": run_id,
        "journal_sha256": sha(journal if isinstance(journal, bytes) else journal.encode()),
        "app_sha256": app,
        "runner_sha256": runner,
        "lanes": 1,
        "slots": 1,
        "stages": stages,
        "count": len(stages),
    }
    data.update(extra)
    return data


def store_entry(stage_id="gate.a", key="k1", run_id="run-1", unix_ms=1, inputs=None,
                evidence=None):
    return {
        "schema": 1,
        "key": key,
        "stage_id": stage_id,
        "run_id": run_id,
        "recorded_unix_ms": unix_ms,
        "inputs": [] if inputs is None else inputs,
        "tools": {},
        "evidence": [] if evidence is None else evidence,
        "harness_protocol": 1,
        "gate_version": "test",
    }


class ProofCheckBase:
    def journal_from_proof(self, text, run_id):
        line = text.splitlines()[0] if text.splitlines() else ""
        if line.startswith("GLANCE_PROOF "):
            try:
                proof = json.loads(line[len("GLANCE_PROOF "):])
                pairs = [(stage["id"], stage["key"]) for stage in proof["stages"]]
                return jf.proof_journal(proof["run_id"], pairs)
            except (KeyError, TypeError, ValueError):
                pass
        return jf.proof_journal(run_id, [("gate.a", "k1")])

    def run_check(self, text, stages, journal=None, app="a" * 64, runner="b" * 64,
                  store_entries=None, other_journals=None, run_id="run-1",
                  extra_env=None):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            proof = root / "proof.txt"
            proof.write_text(text, encoding="utf-8")
            stage_file = root / "stages.txt"
            stage_file.write_text("\n".join(stages) + "\n", encoding="utf-8")
            journal_dir = root / "journals"
            journal_dir.mkdir()
            if journal is None:
                journal = self.journal_from_proof(text, run_id)
            journal_text = journal.decode() if isinstance(journal, bytes) else journal
            (journal_dir / f"{run_id}.jsonl").write_text(journal_text, encoding="utf-8")
            others = other_journals
            if others is None:
                others = {"run-2.jsonl": jf.render([jf.run_note("run-2")])}
            for name, content in others.items():
                if name == f"{run_id}.jsonl":
                    continue
                data = content if isinstance(content, bytes) else content.encode()
                target = journal_dir / name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(data)
            args = [
                sys.executable, str(SCRIPT),
                "--proof", str(proof),
                "--stages", str(stage_file),
                "--app-sha", app,
                "--runner-sha", runner,
                "--journal-dir", str(journal_dir),
            ]
            if store_entries is not None:
                store = root / "store"
                store.mkdir()
                for key, entry in store_entries.items():
                    (store / f"{key}.json").write_text(
                        json.dumps(entry, separators=(",", ":")), encoding="utf-8"
                    )
                args += ["--store-dir", str(store)]
            env = dict(os.environ)
            env.pop("GLANCE_GATE_STORE", None)
            env.update(extra_env or {})
            return subprocess.run(
                args, capture_output=True, text=True, check=False, env=env
            )

    def good(self, *, run_id="run-1", stages=None, journal=None, **overrides):
        data = payload(run_id=run_id, stages=stages, journal=journal, **overrides)
        return "GLANCE_PROOF " + json.dumps(data, separators=(",", ":")) + "\n"


class ProofCheckTest(ProofCheckBase, unittest.TestCase):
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
        result = self.run_check("GLANCE_PROOF " + json.dumps(data), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("lanes", result.stderr)
        data = payload(slots=4)
        result = self.run_check("GLANCE_PROOF " + json.dumps(data), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("slots", result.stderr)

    def test_count_must_match(self):
        data = payload(count=2)
        result = self.run_check("GLANCE_PROOF " + json.dumps(data), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("count", result.stderr)

    def test_unlisted_stage_is_refused(self):
        stages = [{"id": "gate.a", "key": "k1", "run_id": "run-1", "unix_ms": 1},
                  {"id": "gate.extra", "key": "k2", "run_id": "run-1", "unix_ms": 2}]
        result = self.run_check(self.good(stages=stages), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unlisted", result.stderr)

    def test_journal_must_match(self):
        data = payload()
        data["journal_sha256"] = "c" * 64
        result = self.run_check("GLANCE_PROOF " + json.dumps(data), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("journal_sha256", result.stderr)

    def test_journal_run_started_lanes_must_be_one(self):
        journal = jf.proof_journal("run-1", [("gate.a", "k1")], lanes=2)
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("lanes", result.stderr)

    def test_journal_run_started_slots_must_be_one(self):
        journal = jf.proof_journal("run-1", [("gate.a", "k1")], session_slots=2)
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("session slots", result.stderr)

    def test_journal_mode_must_be_hidden(self):
        journal = jf.proof_journal("run-1", [("gate.a", "k1")], mode="visible")
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("hidden", result.stderr)

    def test_journal_stage_ids_must_match_the_allowed_list(self):
        journal = jf.proof_journal(
            "run-1", [("gate.a", "k1"), ("gate.extra", "k2")]
        )
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stage_ids", result.stderr)

    def test_journal_key_must_match_the_proof_key(self):
        journal = jf.proof_journal("run-1", [("gate.a", "k_other")])
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("key", result.stderr)

    def test_journal_stored_stage_is_refused(self):
        journal = jf.proof_journal(
            "run-1",
            [("gate.a", "k1")],
            stored={"gate.a": {"run_id": "old", "recorded_unix_ms": 1}},
        )
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stored", result.stderr)

    def test_journal_failing_stage_outcome_is_refused(self):
        journal = jf.proof_journal(
            "run-1",
            [("gate.a", "k1")],
            outcomes={
                "gate.a": {
                    "outcome": "fail",
                    "verdict": {
                        "verdict": "fail",
                        "class": "product",
                        "reason": "broken",
                    },
                }
            },
        )
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("outcome", result.stderr)

    def test_journal_run_finished_must_pass(self):
        journal = jf.proof_journal(
            "run-1",
            [("gate.a", "k1")],
            run_verdict={
                "verdict": "fail",
                "class": "product",
                "reason": "broken",
            },
        )
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("verdict", result.stderr)

    def test_journal_missing_run_finished_is_refused(self):
        events = [
            jf.run_started("run-1", ["gate.a"]),
            jf.stage_finished("run-1", "gate.a", key="k1"),
        ]
        journal = jf.render(events)
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("run_finished", result.stderr)

    def test_journal_missing_stage_finished_is_refused(self):
        events = [
            jf.run_started("run-1", ["gate.a"]),
            jf.run_finished("run-1"),
        ]
        journal = jf.render(events)
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stage_finished", result.stderr)
        self.assertIn("gate.a", result.stderr)

    def test_journal_duplicate_stage_finished_is_refused(self):
        events = [
            jf.run_started("run-1", ["gate.a"]),
            jf.stage_finished("run-1", "gate.a", key="k1", sequence=1),
            jf.stage_finished("run-1", "gate.a", key="k1", sequence=2),
            jf.run_finished("run-1"),
        ]
        journal = jf.render(events)
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("more than once", result.stderr)

    def test_journal_unknown_kind_is_refused(self):
        events = [
            jf.run_started("run-1", ["gate.a"]),
            jf.stage_finished("run-1", "gate.a", key="k1"),
            {"kind": "surprise", "schema": 5, "run_id": "run-1", "time_ms": 1},
            jf.run_finished("run-1"),
        ]
        journal = jf.render(events)
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("kind", result.stderr)

    def test_journal_schema_must_be_known(self):
        events = [
            jf.run_started("run-1", ["gate.a"]),
            jf.stage_finished("run-1", "gate.a", key="k1"),
            jf.run_finished("run-1"),
        ]
        events[0]["schema"] = 99
        journal = jf.render(events)
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("schema", result.stderr)

    def test_corrupt_journal_is_refused_even_with_a_matching_hash(self):
        journal = b"not json\n"
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("JSON", result.stderr)

    def test_journal_with_a_non_json_constant_is_refused(self):
        events = [
            jf.run_started("run-1", ["gate.a"]),
            jf.stage_finished("run-1", "gate.a", key="k1"),
            jf.run_finished("run-1"),
        ]
        journal = jf.render(events) + (
            '{"kind":"run_note","schema":5,"run_id":"run-1","note":NaN,"time_ms":1}\n'
        )
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("JSON", result.stderr)

    def test_non_storable_stage_without_a_journal_key_is_accepted(self):
        stages = [{"id": "probe.focus.end", "key": "k_probe", "run_id": "run-1",
                   "unix_ms": 1}]
        journal = jf.proof_journal("run-1", [("probe.focus.end", None)])
        result = self.run_check(
            self.good(stages=stages, journal=journal), ["probe.focus.end"],
            journal=journal,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_check_stage_without_a_key_or_reason_is_accepted(self):
        stages = [{"id": "settings.hidden.check", "key": "k_check",
                   "run_id": "run-1", "unix_ms": 1}]
        events = [
            jf.run_started("run-1", ["settings.hidden.check"]),
            {
                "kind": "stage_started",
                "schema": 5,
                "run_id": "run-1",
                "stage_id": "settings.hidden.check",
                "sequence": 1,
                "tier": "hidden",
                "priority": "foreground",
                "time_ms": 1,
            },
            jf.stage_finished("run-1", "settings.hidden.check"),
            jf.run_finished("run-1"),
        ]
        journal = jf.render(events)
        result = self.run_check(
            self.good(stages=stages, journal=journal),
            ["settings.hidden.check"],
            journal=journal,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_keyless_command_stage_needs_a_reason(self):
        stages = [{"id": "probe.focus.end", "key": "k_probe", "run_id": "run-1",
                   "unix_ms": 1}]
        events = [
            jf.run_started("run-1", ["probe.focus.end"]),
            {
                "kind": "stage_started",
                "schema": 5,
                "run_id": "run-1",
                "stage_id": "probe.focus.end",
                "sequence": 1,
                "tier": "hidden",
                "priority": "background",
                "process": {"token": 1, "pid": 2},
                "time_ms": 1,
            },
            jf.stage_finished("run-1", "probe.focus.end"),
            jf.run_finished("run-1"),
        ]
        journal = jf.render(events)
        result = self.run_check(
            self.good(stages=stages, journal=journal), ["probe.focus.end"],
            journal=journal,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("neither a key", result.stderr)

    def test_settings_hidden_warn_exit_75_is_accepted(self):
        stages = [{"id": "settings.hidden", "key": "k_hidden", "run_id": "run-1",
                   "unix_ms": 1}]
        events = [
            jf.run_started("run-1", ["settings.hidden"]),
            jf.stage_finished(
                "run-1",
                "settings.hidden",
                unstorable="the hidden timing is evidence only",
                outcome={
                    "outcome": "warn",
                    "verdict": {
                        "verdict": "fail",
                        "class": "harness",
                        "reason": "exit 75 (inconclusive)",
                    },
                },
                exit={"code": 75, "signal": None},
            ),
            jf.run_finished("run-1"),
        ]
        journal = jf.render(events)
        result = self.run_check(
            self.good(stages=stages, journal=journal), ["settings.hidden"],
            journal=journal,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_later_journal_failure_with_the_same_key_is_refused(self):
        later = jf.render([
            jf.stage_finished(
                "run-2",
                "gate.a",
                key="k1",
                outcome={
                    "outcome": "fail",
                    "verdict": {
                        "verdict": "fail",
                        "class": "product",
                        "reason": "later failure",
                    },
                },
            ),
        ])
        result = self.run_check(
            self.good(), ["gate.a"],
            other_journals={"run-2.jsonl": later},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("later", result.stderr)

    def test_unreadable_later_journal_is_refused(self):
        result = self.run_check(
            self.good(), ["gate.a"],
            other_journals={"run-2.jsonl": b"not json\n"},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("later", result.stderr)
        self.assertIn("cannot be read", result.stderr)

    def test_a_watch_jsonl_in_a_subdirectory_is_not_a_journal(self):
        # The runner writes the user-input detector to `<journal-dir>/watch/`; the scan is
        # deliberately non-recursive, so the detector's JSONL cannot be read as a journal.
        watch = b'{"ts":1.0,"x":1,"y":2,"type":5,"pid":0}\n'
        result = self.run_check(
            self.good(), ["gate.a"],
            other_journals={"watch/user-input-run-1.jsonl": watch},
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_watch_jsonl_in_the_journal_root_is_still_refused(self):
        # Keep the scan strict: a stray detector file in the journal root is still an
        # unreadable journal and must never be skipped.
        watch = b'{"ts":1.0,"x":1,"y":2,"type":5,"pid":0}\n'
        result = self.run_check(
            self.good(), ["gate.a"],
            other_journals={"user-input-run-1.jsonl": watch},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cannot be read", result.stderr)

    def test_a_passing_later_journal_with_the_same_key_is_accepted(self):
        later = jf.render([
            jf.stage_finished("run-2", "gate.a", key="k1"),
        ])
        result = self.run_check(
            self.good(), ["gate.a"],
            other_journals={"run-2.jsonl": later},
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_store_entry_must_name_the_proved_stage(self):
        result = self.run_check(
            self.good(), ["gate.a"],
            store_entries={"k1": store_entry()},
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_missing_store_entry_is_refused(self):
        result = self.run_check(
            self.good(), ["gate.a"], store_entries={}
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("store entry", result.stderr)

    def test_store_entry_with_another_run_is_refused(self):
        result = self.run_check(
            self.good(), ["gate.a"],
            store_entries={"k1": store_entry(run_id="another-run")},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("store entry", result.stderr)

    def test_store_entry_with_another_stage_is_refused(self):
        result = self.run_check(
            self.good(), ["gate.a"],
            store_entries={"k1": store_entry(stage_id="gate.other")},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("store entry", result.stderr)

    def test_glance_gate_store_environment_is_used(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = Path(tmp)
            (store / "k1.json").write_text(
                json.dumps(store_entry(), separators=(",", ":")), encoding="utf-8"
            )
            result = self.run_check(
                self.good(), ["gate.a"],
                extra_env={"GLANCE_GATE_STORE": str(store)},
            )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_empty_glance_gate_store_environment_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_check(
                self.good(), ["gate.a"],
                extra_env={"GLANCE_GATE_STORE": tmp},
            )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("store entry", result.stderr)

    def test_proof_stage_run_id_must_match(self):
        stages = [{"id": "gate.a", "key": "k1", "run_id": "another-run",
                   "unix_ms": 1}]
        result = self.run_check(self.good(stages=stages), ["gate.a"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("run_id", result.stderr)

    def test_committed_stage_list_includes_the_soak(self):
        ids = [
            line.strip() for line in STAGES.read_text(encoding="utf-8").splitlines()
            if line.strip() and not line.strip().startswith("#")
        ]
        self.assertIn("soak.chained-10", ids)
        self.assertIn("scenario.hidden-flow.blank.canary", ids)
        self.assertEqual(len(ids), len(set(ids)))
        self.assertGreaterEqual(len(ids), 30)


class StageAttemptProofTest(ProofCheckBase, unittest.TestCase):
    """`JournalEvent::StageAttempt` must be as strict as `proved.rs`.

    `StageOutcome` is tagged `outcome`, so a valid record is
    `{"outcome": "invalid", "reason": "real user input moved the cursor or changed the front app"}`
    — not `{"kind": "invalid", ...}` and not the dispatch's old reason text.
    """

    def journal(self, run_id="run-1", stage_id="gate.a", attempts=(), finish_checks=None,
                after_finish=False, key="k1", sequence=1):
        events = [jf.run_started(run_id, [stage_id])]
        finish = jf.stage_finished(
            run_id, stage_id, key=key, sequence=sequence, checks=finish_checks
        )
        if after_finish:
            events.append(finish)
            events.extend(attempts)
        else:
            events.extend(attempts)
            events.append(finish)
        events.append(jf.run_finished(run_id))
        return jf.render(events)

    def check_attempts(self, attempts, *, stage_id="gate.a", allowed=None,
                       finish_checks=None, after_finish=False, key="k1", **kwargs):
        journal = self.journal(
            stage_id=stage_id,
            attempts=attempts,
            finish_checks=finish_checks,
            after_finish=after_finish,
            key=key,
            **kwargs,
        )
        stages = [{"id": stage_id, "key": key, "run_id": "run-1", "unix_ms": 1}]
        allowed = [stage_id] if allowed is None else allowed
        return self.run_check(
            self.good(stages=stages, journal=journal), allowed, journal=journal
        )

    def attempt(self, number, **kwargs):
        return jf.stage_attempt("run-1", kwargs.pop("stage_id", "gate.a"),
                                attempt=number, **kwargs)

    def test_one_valid_attempt_before_a_pass_is_accepted(self):
        result = self.check_attempts([self.attempt(1)])
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_two_valid_attempts_before_a_pass_are_accepted(self):
        result = self.check_attempts([self.attempt(1), self.attempt(2)])
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_three_attempts_for_one_stage_are_refused(self):
        result = self.check_attempts(
            [self.attempt(1), self.attempt(2), self.attempt(3)]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid attempts", result.stderr)

    def test_an_attempt_for_another_reason_is_refused(self):
        result = self.check_attempts([self.attempt(1, reason="a tool crashed")])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_the_dispatches_old_reason_text_is_refused(self):
        # `StageOutcome::Invalid` carries `run::USER_INPUT_INVALID`, not a paraphrase.
        result = self.check_attempts(
            [self.attempt(1, reason="real user input during hidden stage")]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_the_old_kind_invalid_shape_is_refused(self):
        # `StageOutcome` is tagged `outcome`, not `kind`; `{"kind": "invalid"}` is not the
        # serde shape the runner writes.
        attempt = self.attempt(1)
        attempt["outcome"] = {
            "kind": "invalid",
            "reason": jf.USER_INPUT_INVALID,
        }
        result = self.check_attempts([attempt])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid", result.stderr)

    def test_a_dylib_attributed_attempt_is_refused(self):
        result = self.check_attempts(
            [self.attempt(1, checks=[jf.user_input_check(source="dylib")])]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_a_harness_attributed_attempt_is_refused(self):
        result = self.check_attempts(
            [self.attempt(1, checks=[jf.user_input_check(attribution="harness")])]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_an_attempt_with_an_unexpected_product_failure_is_refused(self):
        result = self.check_attempts(
            [
                self.attempt(
                    1,
                    checks=[
                        jf.user_input_check(),
                        {"id": "product_check", "ok": False, "detail": {}},
                    ],
                )
            ]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_an_attempt_with_no_failed_check_is_refused(self):
        result = self.check_attempts(
            [self.attempt(1, checks=[jf.user_input_check(ok=True)])]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_a_canary_attempt_may_keep_its_expected_failure(self):
        expected = {
            "id": "hover_opens_with_settings_behind_another_app",
            "ok": False,
            "detail": {"attribution": "none", "real_events": 0},
        }
        result = self.check_attempts(
            [
                self.attempt(
                    1,
                    stage_id="scenario.reg027.canary",
                    checks=[expected, jf.user_input_check("real_cursor_unchanged")],
                )
            ],
            stage_id="scenario.reg027.canary",
            finish_checks=[expected],
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_canary_attempt_whose_target_passed_is_refused(self):
        # A user move must never buy a retry for an attempt whose canary target passed. The
        # expected failure set the final pass reports is the minimum every invalid attempt must
        # also report; a passed target is not a failure, so the attempt is not user-only.
        expected = {
            "id": "hover_opens_with_settings_behind_another_app",
            "ok": False,
            "detail": {"attribution": "none", "real_events": 0},
        }
        passed_target = {
            "id": "hover_opens_with_settings_behind_another_app",
            "ok": True,
            "detail": {"attribution": "none", "real_events": 0},
        }
        result = self.check_attempts(
            [
                self.attempt(
                    1,
                    stage_id="scenario.reg027.canary",
                    checks=[passed_target, jf.user_input_check("real_cursor_unchanged")],
                )
            ],
            stage_id="scenario.reg027.canary",
            finish_checks=[expected],
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_a_canary_attempt_that_omits_its_target_is_refused(self):
        expected = {
            "id": "hover_opens_with_settings_behind_another_app",
            "ok": False,
            "detail": {"attribution": "none", "real_events": 0},
        }
        result = self.check_attempts(
            [
                self.attempt(
                    1,
                    stage_id="scenario.reg027.canary",
                    checks=[jf.user_input_check("real_cursor_unchanged")],
                )
            ],
            stage_id="scenario.reg027.canary",
            finish_checks=[expected],
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_an_attempt_for_an_unlisted_stage_is_refused(self):
        journal = jf.render(
            [
                jf.run_started("run-1", ["gate.a"]),
                jf.stage_attempt("run-1", "gate.extra"),
                jf.stage_finished("run-1", "gate.a", key="k1"),
                jf.run_finished("run-1"),
            ]
        )
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unlisted", result.stderr)

    def test_an_attempt_with_a_non_invalid_outcome_is_refused(self):
        attempt = self.attempt(1)
        attempt["outcome"] = {
            "outcome": "fail",
            "verdict": {
                "verdict": "fail",
                "class": "product",
                "reason": "broken",
            },
        }
        result = self.check_attempts([attempt])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid", result.stderr)

    def test_an_attempt_after_its_stage_finished_is_refused(self):
        result = self.check_attempts([self.attempt(1)], after_finish=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("before", result.stderr)

    def test_duplicate_attempt_numbers_are_refused(self):
        result = self.check_attempts([self.attempt(1), self.attempt(1)])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("attempt", result.stderr)

    def test_an_attempt_without_checks_is_refused(self):
        result = self.check_attempts([self.attempt(1, checks=[])])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("real user input", result.stderr)

    def test_an_attempt_sequence_must_match_the_finish(self):
        result = self.check_attempts([self.attempt(1, sequence=2)])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("sequence", result.stderr)

    def test_a_stage_finished_with_an_invalid_outcome_is_refused(self):
        events = [
            jf.run_started("run-1", ["gate.a"]),
            jf.stage_finished(
                "run-1",
                "gate.a",
                key="k1",
                outcome={"outcome": "invalid", "reason": jf.USER_INPUT_INVALID},
            ),
            jf.run_finished("run-1"),
        ]
        journal = jf.render(events)
        result = self.run_check(
            self.good(journal=journal), ["gate.a"], journal=journal
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid", result.stderr)

    def test_a_stage_attempt_with_the_wrong_schema_is_refused(self):
        attempt = self.attempt(1)
        attempt["schema"] = 4
        result = self.check_attempts([attempt])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("schema", result.stderr)


class SoakAttemptProofTest(ProofCheckBase, unittest.TestCase):
    """The soak's internal replaced runs are not `stage_attempt` records.

    The runner reads `SOAK ... invalid_user_runs=N` and writes a
    `soak.invalid-user-runs` check; that check is the proof's only evidence of the
    soak's own retries. A passing soak must show it, with at most two replaced runs
    and a live detector.
    """

    def soak_journal(self, checks, repeats=10):
        events = [
            jf.run_started("run-1", ["soak.chained-10"]),
            jf.stage_finished(
                "run-1",
                "soak.chained-10",
                key="k_soak",
                repeats=repeats,
                checks=checks,
            ),
            jf.run_finished("run-1"),
        ]
        return jf.render(events)

    def run_soak(self, checks, repeats=10):
        journal = self.soak_journal(checks, repeats=repeats)
        stages = [
            {"id": "soak.chained-10", "key": "k_soak", "run_id": "run-1", "unix_ms": 1}
        ]
        return self.run_check(
            self.good(stages=stages, journal=journal),
            ["soak.chained-10"],
            journal=journal,
        )

    def test_a_soak_with_two_replaced_runs_is_accepted(self):
        result = self.run_soak(
            [
                {
                    "id": "soak.invalid-user-runs",
                    "ok": True,
                    "detail": {"invalid_user_runs": 2},
                }
            ]
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_soak_above_the_invalid_cap_is_refused(self):
        result = self.run_soak(
            [
                {
                    "id": "soak.invalid-user-runs",
                    "ok": False,
                    "detail": {"invalid_user_runs": 3},
                }
            ]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid_user_runs", result.stderr)

    def test_a_soak_with_a_failed_invalid_user_runs_check_is_refused(self):
        result = self.run_soak(
            [
                {
                    "id": "soak.invalid-user-runs",
                    "ok": False,
                    "detail": {"invalid_user_runs": 1},
                }
            ]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid_user_runs", result.stderr)

    def test_a_soak_with_a_dead_detector_check_is_refused(self):
        result = self.run_soak(
            [
                {
                    "id": "soak.invalid-user-runs",
                    "ok": True,
                    "detail": {"invalid_user_runs": 1},
                },
                {
                    "id": "soak.user-input-alive",
                    "ok": False,
                    "detail": {
                        "invalid_user_runs": 1,
                        "problem": "the user-input detector is not running",
                    },
                },
            ]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("detector", result.stderr)

    def test_a_soak_without_the_invalid_user_runs_check_is_refused(self):
        result = self.run_soak([])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("soak.invalid-user-runs", result.stderr)

    def test_a_soak_with_a_non_integer_count_is_refused(self):
        result = self.run_soak(
            [
                {
                    "id": "soak.invalid-user-runs",
                    "ok": True,
                    "detail": {"invalid_user_runs": "two"},
                }
            ]
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid_user_runs", result.stderr)

    def test_a_soak_that_did_not_repeat_ten_times_is_refused(self):
        # `proved.rs` compares repeats to the plan; a soak that ran once is not the
        # ten chained runs the stage claims.
        result = self.run_soak(
            [
                {
                    "id": "soak.invalid-user-runs",
                    "ok": True,
                    "detail": {"invalid_user_runs": 0},
                }
            ],
            repeats=1,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("repeats", result.stderr)


if __name__ == "__main__":
    unittest.main()
