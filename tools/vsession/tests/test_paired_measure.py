#!/usr/bin/env python3
"""Behavioural tests for the #172 paired shorter-measurements proof harness.

The tool only records and judges paired evidence (6s vs 14s memory, 10s vs 30s idle
CPU over panes 0, 1, 2). It never activates shorter measurements and never changes
ADR 0006 ceilings. Any doubt -- missing or malformed data, a duplicate run_id, too
few pairs, a memory delta over 0.10 MB on any pair, or a CPU verdict flip on any
pane -- is KeepCurrent / refused, never a pass.
"""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/vsession-paired-measure.py"
COMMIT = "a6aa04d00000000000000000000000000000000"
TS = "2026-12-10T01:02:03Z"


def cli(*args):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *[str(arg) for arg in args]],
        capture_output=True,
        text=True,
        check=False,
    )


def idle_pairs(overrides=None):
    overrides = overrides or {}
    pairs = []
    for pane in (0, 1, 2):
        cpu10, cpu30, ceiling = overrides.get(pane, (0.05, 0.06, 0.1))
        pairs.append(
            {
                "pane_id": pane,
                "cpu_10s_pct": cpu10,
                "cpu_30s_pct": cpu30,
                "ceiling_pct": ceiling,
            }
        )
    return pairs


def record_dict(
    run_id,
    tier="hidden",
    open_6s=26.0,
    open_14s=26.05,
    close_6s=24.4,
    close_14s=24.45,
    idle=None,
):
    return {
        "run_id": run_id,
        "tier": tier,
        "commit": COMMIT,
        "timestamp_utc": TS,
        "memory_pair": {
            "open_6s_mb": open_6s,
            "open_14s_mb": open_14s,
            "close_6s_mb": close_6s,
            "close_14s_mb": close_14s,
        },
        "idle_cpu_pairs": idle if idle is not None else idle_pairs(),
    }


def study(hidden=17, visible=3, mutate=None):
    records = []
    for index in range(hidden):
        records.append(record_dict(f"hidden-{index:02}"))
    for index in range(visible):
        records.append(record_dict(f"visible-{index:02}", tier="visible"))
    if mutate is not None:
        mutate(records)
    return records


def write_jsonl(path, records):
    path.write_text(
        "".join(json.dumps(record) + "\n" for record in records), encoding="utf-8"
    )


def judge(records, extra=("--json",)):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "paired.jsonl"
        if isinstance(records, str):
            path.write_text(records, encoding="utf-8")
        else:
            write_jsonl(path, records)
        result = cli("judge", "--input", path, *extra)
        payload = json.loads(result.stdout) if "--json" in extra and result.stdout.strip() else {}
        return result, payload


def paired_log(
    open_6s="26.00",
    open_14s="26.05",
    close_6s="24.40",
    close_14s="24.45",
    idle=None,
    range_open=None,
    range_closed=None,
    done=True,
    extra_lines=(),
):
    """A paired Settings log: real Settings-gate field names (main.rs `GATE idle`,
    `GATE memory_open_mb=`, `GATE memory_close ... after_mb=`, `GATE_RANGE ...`)
    carrying both durations, disambiguated by the same `seconds=` token the idle
    lines already use."""
    idle = idle if idle is not None else {
        (0, 10): "0.050", (0, 30): "0.060",
        (1, 10): "0.050", (1, 30): "0.060",
        (2, 10): "0.050", (2, 30): "0.060",
    }
    lines = []
    for (pane, seconds), cpu in sorted(idle.items()):
        lines.append(
            f"GATE idle pane={pane} cpu_pct={cpu} seconds={seconds} "
            "pointer_inside=false threads=[]"
        )
    lines.append(
        f"GATE memory_open_mb={open_6s} memory_open_resident_mb=30.00 "
        "open_graphics_mb=0.00 memory_pane_graphics_mb=0.00 vmmap=/tmp/open6.txt seconds=6"
    )
    lines.append(
        f"GATE memory_open_mb={open_14s} memory_open_resident_mb=30.00 "
        "open_graphics_mb=0.00 memory_pane_graphics_mb=0.00 vmmap=/tmp/open14.txt seconds=14"
    )
    lines.append(
        f"GATE memory_close closed=true close_ms=120 after_mb={close_6s} "
        "cpu_total_s=1.234 seconds=6"
    )
    lines.append(
        f"GATE memory_close closed=true close_ms=120 after_mb={close_14s} "
        "cpu_total_s=1.234 seconds=14"
    )
    if range_open != "":
        lines.append(
            f"GATE_RANGE name=settings_open_mb measured_mb={range_open or open_14s} "
            "floor_mb=28.00 max_mb=33.00 under_floor_mb=1.95 verdict=within"
        )
    if range_closed != "":
        lines.append(
            f"GATE_RANGE name=settings_closed_mb measured_mb={range_closed or close_14s} "
            "floor_mb=24.40 max_mb=29.40 over_floor_mb=0.05 verdict=above_floor"
        )
    lines.extend(extra_lines)
    if done:
        lines.append("GATE done")
    return "\n".join(lines) + "\n"


# Today's single-duration Settings log (no paired readings): must be refused.
ORDINARY_LOG = """GATE idle pane=0 cpu_pct=0.050 seconds=30 pointer_inside=false threads=[]
GATE idle pane=1 cpu_pct=0.050 seconds=30 pointer_inside=false threads=[]
GATE idle pane=2 cpu_pct=0.050 seconds=30 pointer_inside=false threads=[]
GATE memory_open_mb=26.05 memory_open_resident_mb=30.00 open_graphics_mb=0.00
GATE close10_mb=24.45 graphics_mb=0.00 vmmap=/tmp/close.txt
GATE_RANGE name=settings_open_mb measured_mb=26.05 floor_mb=28.00 max_mb=33.00 verdict=within
GATE_RANGE name=settings_closed_mb measured_mb=24.45 floor_mb=24.40 max_mb=29.40 verdict=above_floor
GATE done
"""


def record(log_text, run_id="run-1", tier="hidden", out_name="paired.jsonl", extra=()):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        log = root / "settings.log"
        log.write_text(log_text, encoding="utf-8")
        out = root / out_name
        result = cli(
            "record", "--out", out, "--run-id", run_id, "--tier", tier,
            "--settings-log", log, *extra,
        )
        records = []
        if out.is_file():
            records = [json.loads(line) for line in out.read_text().splitlines() if line.strip()]
        return result, records, out, root


def record_into(tmp, log_text, run_id, tier="hidden"):
    root = Path(tmp)
    log = root / f"{run_id}.log"
    log.write_text(log_text, encoding="utf-8")
    out = root / "paired.jsonl"
    result = cli(
        "record", "--out", out, "--run-id", run_id, "--tier", tier,
        "--settings-log", log, "--commit", COMMIT, "--timestamp-utc", TS,
    )
    return result, out


class JudgeTest(unittest.TestCase):
    def test_twenty_agreeing_pairs_with_three_visible_pass(self):
        result, payload = judge(study())
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(payload["decision"], "EligibleForProposal")
        self.assertEqual(payload["reasons"], [])
        summary = payload["summary"]
        self.assertEqual(summary["total_pairs"], 20)
        self.assertEqual(summary["hidden_pairs"], 17)
        self.assertEqual(summary["visible_pairs"], 3)
        self.assertAlmostEqual(summary["max_open_delta_mb"], 0.05)
        self.assertAlmostEqual(summary["max_close_delta_mb"], 0.05)
        self.assertEqual(summary["cpu_verdict_mismatches"], 0)
        # Passing never activates shorter measurements on its own.
        self.assertIs(summary["requires_user_yes_and_adr_0006"], True)

    def test_plain_output_names_the_decision(self):
        result, _ = judge(study(), extra=())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("EligibleForProposal", result.stdout)
        self.assertIn("total_pairs=20", result.stdout)

    def test_nineteen_pairs_keep_current(self):
        result, payload = judge(study(hidden=16))
        self.assertEqual(result.returncode, 1)
        self.assertEqual(payload["decision"], "KeepCurrent")
        self.assertTrue(any("insufficient_pairs" in r and "19" in r for r in payload["reasons"]))

    def test_two_visible_pairs_keep_current(self):
        result, payload = judge(study(hidden=18, visible=2))
        self.assertEqual(result.returncode, 1)
        self.assertTrue(
            any("insufficient_visible_pairs" in r for r in payload["reasons"]), payload
        )

    def test_empty_input_keeps_current(self):
        result, payload = judge("")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(payload["decision"], "KeepCurrent")
        self.assertIs(payload["summary"]["requires_user_yes_and_adr_0006"], True)

    def test_memory_delta_exactly_0_10_passes(self):
        def mutate(records):
            records[0]["memory_pair"]["open_6s_mb"] = 26.00
            records[0]["memory_pair"]["open_14s_mb"] = 26.10
            records[0]["memory_pair"]["close_6s_mb"] = 24.40
            records[0]["memory_pair"]["close_14s_mb"] = 24.50

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 0, payload)
        self.assertAlmostEqual(payload["summary"]["max_open_delta_mb"], 0.10)
        self.assertAlmostEqual(payload["summary"]["max_close_delta_mb"], 0.10)

    def test_memory_delta_0_101_fails_and_names_run_and_delta(self):
        def mutate(records):
            records[5]["memory_pair"]["open_14s_mb"] = 26.101

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 1)
        self.assertEqual(payload["decision"], "KeepCurrent")
        self.assertTrue(
            any("hidden-05" in r and "open" in r and "0.101" in r for r in payload["reasons"]),
            payload,
        )

    def test_memory_delta_a_hair_over_0_10_fails_no_epsilon_hide(self):
        def mutate(records):
            records[0]["memory_pair"]["open_6s_mb"] = 26.0
            records[0]["memory_pair"]["open_14s_mb"] = 26.1000000001

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 1, payload)
        self.assertEqual(payload["decision"], "KeepCurrent")

    def test_close_delta_0_11_fails_even_when_open_agrees(self):
        def mutate(records):
            records[-1]["memory_pair"]["close_14s_mb"] = 24.51

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 1)
        self.assertTrue(
            any("visible-02" in r and "close" in r and "0.11" in r for r in payload["reasons"]),
            payload,
        )

    def test_cpu_flip_on_one_pane_fails_and_names_run_and_pane(self):
        def mutate(records):
            records[3]["idle_cpu_pairs"] = idle_pairs({1: (0.09, 0.11, 0.1)})

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 1)
        self.assertEqual(payload["summary"]["cpu_verdict_mismatches"], 1)
        self.assertTrue(
            any("cpu_verdict_mismatch" in r and "hidden-03" in r and "pane=1" in r
                for r in payload["reasons"]),
            payload,
        )

    def test_cpu_flip_other_direction_fails(self):
        def mutate(records):
            records[0]["idle_cpu_pairs"] = idle_pairs({2: (0.20, 0.05, 0.1)})

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 1)
        self.assertEqual(payload["summary"]["cpu_verdict_mismatches"], 1)

    def test_cpu_agreeing_to_fail_is_agreement(self):
        def mutate(records):
            records[0]["idle_cpu_pairs"] = idle_pairs(
                {pane: (0.20, 0.30, 0.1) for pane in (0, 1, 2)}
            )

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 0, payload)
        self.assertEqual(payload["summary"]["cpu_verdict_mismatches"], 0)

    def test_cpu_at_ceiling_on_both_durations_agrees(self):
        def mutate(records):
            records[0]["idle_cpu_pairs"] = idle_pairs(
                {pane: (0.1, 0.1, 0.1) for pane in (0, 1, 2)}
            )

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 0, payload)

    def test_stored_per_pane_ceiling_is_judged(self):
        def mutate(records):
            records[1]["idle_cpu_pairs"] = idle_pairs({0: (0.04, 0.06, 0.05)})

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 1)
        self.assertEqual(payload["summary"]["cpu_verdict_mismatches"], 1)

    def test_duplicate_run_id_keeps_current(self):
        def mutate(records):
            records[1]["run_id"] = records[0]["run_id"]

        result, payload = judge(study(mutate=mutate))
        self.assertEqual(result.returncode, 1)
        self.assertEqual(payload["decision"], "KeepCurrent")
        self.assertTrue(any("duplicate_run_id" in r for r in payload["reasons"]), payload)

    def test_missing_input_file_keeps_current(self):
        result = cli("judge", "--input", "/nonexistent/paired.jsonl", "--json")
        self.assertEqual(result.returncode, 1)
        payload = json.loads(result.stdout)
        self.assertEqual(payload["decision"], "KeepCurrent")


class JudgeMalformedTest(unittest.TestCase):
    def assert_refused(self, text):
        result, payload = judge(text)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(payload.get("decision"), "KeepCurrent", payload)
        self.assertTrue(payload.get("reasons"), payload)

    def test_malformed_line_is_named(self):
        text = json.dumps(record_dict("a")) + "\nnot json\n"
        result, payload = judge(text)
        self.assertEqual(result.returncode, 1)
        self.assertTrue(any("line 2" in r for r in payload["reasons"]), payload)

    def test_unknown_and_missing_fields_refused(self):
        bad = record_dict("a")
        bad["extra"] = 1
        self.assert_refused(json.dumps(bad) + "\n")

        bad = record_dict("a")
        del bad["commit"]
        self.assert_refused(json.dumps(bad) + "\n")

        bad = record_dict("a")
        bad["memory_pair"]["open_6s_gb"] = 0
        self.assert_refused(json.dumps(bad) + "\n")

        bad = record_dict("a")
        bad["idle_cpu_pairs"][0]["extra"] = 1
        self.assert_refused(json.dumps(bad) + "\n")

        bad = record_dict("a")
        del bad["memory_pair"]["close_14s_mb"]
        self.assert_refused(json.dumps(bad) + "\n")

    def test_wrong_types_refused(self):
        for mutate in (
            lambda r: r["memory_pair"].update(open_6s_mb="26.0"),
            lambda r: r["idle_cpu_pairs"][0].update(cpu_10s_pct=True),
            lambda r: r["idle_cpu_pairs"][1].update(pane_id=1.0),
            lambda r: r["idle_cpu_pairs"][1].update(pane_id=-1),
            lambda r: r["idle_cpu_pairs"][1].update(pane_id="1"),
            lambda r: r.update(tier="Visible"),
            lambda r: r.update(tier="visble"),
            lambda r: r.update(tier=1),
            lambda r: r["memory_pair"].update(open_6s_mb=-26.0),
            lambda r: r["idle_cpu_pairs"][0].update(cpu_30s_pct=-0.06),
            lambda r: r["idle_cpu_pairs"][0].update(ceiling_pct=-0.1),
            lambda r: r.update(run_id=""),
            lambda r: r.update(commit=""),
            lambda r: r.update(timestamp_utc="not-a-time"),
            lambda r: r.update(timestamp_utc="2026-13-10T01:02:03Z"),
            lambda r: r.update(timestamp_utc="2026-12-10T01:02:03"),
        ):
            bad = record_dict("a")
            mutate(bad)
            self.assert_refused(json.dumps(bad) + "\n")

    def test_pane_set_must_be_exactly_0_1_2_each_once(self):
        for pairs in (
            idle_pairs()[:2],
            idle_pairs({2: (0.05, 0.06, 0.1)}) + [idle_pairs()[0]],
            [dict(p, pane_id=7) if p["pane_id"] == 2 else p for p in idle_pairs()],
        ):
            bad = record_dict("a", idle=[dict(p) for p in pairs])
            if len(pairs) == 4:
                bad["idle_cpu_pairs"][2]["pane_id"] = 0
            self.assert_refused(json.dumps(bad) + "\n")

    def test_nan_and_infinity_literals_refused(self):
        good = json.dumps(record_dict("a"))
        self.assert_refused(good.replace("26.0", "NaN") + "\n")
        self.assert_refused(good.replace("26.0", "Infinity") + "\n")
        self.assert_refused(good.replace("26.0", "1e999") + "\n")

    def test_duplicate_json_key_refused(self):
        good = json.dumps(record_dict("a"))
        doubled = good.replace('"run_id": "a"', '"run_id": "a", "run_id": "a"')
        self.assert_refused(doubled + "\n")

    def test_non_object_line_refused(self):
        self.assert_refused("[1, 2, 3]\n")
        self.assert_refused("42\n")


class RecordTest(unittest.TestCase):
    def test_record_parses_a_paired_settings_log(self):
        result, records, _out, _root = record(
            paired_log(), extra=("--commit", COMMIT, "--timestamp-utc", TS)
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(records), 1)
        entry = records[0]
        self.assertEqual(entry["run_id"], "run-1")
        self.assertEqual(entry["tier"], "hidden")
        self.assertEqual(entry["commit"], COMMIT)
        self.assertEqual(entry["timestamp_utc"], TS)
        self.assertEqual(
            entry["memory_pair"],
            {
                "open_6s_mb": 26.0,
                "open_14s_mb": 26.05,
                "close_6s_mb": 24.4,
                "close_14s_mb": 24.45,
            },
        )
        self.assertEqual([p["pane_id"] for p in entry["idle_cpu_pairs"]], [0, 1, 2])
        for pair in entry["idle_cpu_pairs"]:
            self.assertAlmostEqual(pair["cpu_10s_pct"], 0.05)
            self.assertAlmostEqual(pair["cpu_30s_pct"], 0.06)
            # Today's target5 idle ceiling (main.rs: pct > 0.1 fails).
            self.assertAlmostEqual(pair["ceiling_pct"], 0.1)

    def test_record_defaults_commit_from_git_and_timestamp_now(self):
        result, records, _out, _root = record(paired_log(), tier="visible")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(records[0]["commit"]), 40)
        self.assertTrue(all(c in "0123456789abcdef" for c in records[0]["commit"]))
        self.assertTrue(records[0]["timestamp_utc"].endswith("Z"))
        self.assertEqual(records[0]["tier"], "visible")

    def test_record_refuses_an_ordinary_single_duration_log(self):
        result, records, out, _root = record(ORDINARY_LOG)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(records, [])
        self.assertFalse(out.exists())
        self.assertIn("open_6s", result.stderr + result.stdout)

    def test_record_refuses_each_missing_paired_reading(self):
        missing_open6 = paired_log().replace(" seconds=6", "", 1)
        missing_idle = paired_log(idle={
            (0, 10): "0.050", (0, 30): "0.060",
            (1, 10): "0.050", (1, 30): "0.060",
            (2, 30): "0.060",
        })
        for name, text in (
            ("open_6s missing", missing_open6),
            ("idle pane2 10s missing", missing_idle),
            ("close_14s missing", paired_log().replace(" seconds=14", "", 2)),
        ):
            with self.subTest(case=name):
                result, records, out, _root = record(text)
                self.assertEqual(result.returncode, 1, text)
                self.assertEqual(records, [])
                self.assertFalse(out.exists())

    def test_record_requires_gate_range_rows_matching_the_14s_readings(self):
        for name, text in (
            ("range open missing", paired_log(range_open="")),
            ("range closed missing", paired_log(range_closed="")),
            ("range open mismatch", paired_log(range_open="26.99")),
            ("range closed mismatch", paired_log(range_closed="24.99")),
        ):
            with self.subTest(case=name):
                result, records, out, _root = record(text)
                self.assertEqual(result.returncode, 1, text)
                self.assertEqual(records, [])
                self.assertFalse(out.exists())

    def test_record_accepts_identical_duplicate_gate_range_rows(self):
        repeated = (
            "GATE_RANGE name=settings_open_mb measured_mb=26.05 floor_mb=28.00 "
            "max_mb=33.00 under_floor_mb=1.95 verdict=within\n"
        )
        result, records, _out, _root = record(paired_log(extra_lines=(repeated,)))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(records), 1)

    def test_record_refuses_conflicting_gate_range_rows(self):
        conflicting = (
            "GATE_RANGE name=settings_open_mb measured_mb=26.99 floor_mb=28.00 "
            "max_mb=33.00 verdict=within\n"
        )
        result, records, _out, _root = record(paired_log(extra_lines=(conflicting,)))
        self.assertEqual(result.returncode, 1)
        self.assertEqual(records, [])

    def test_record_refuses_incomplete_and_duplicated_logs(self):
        cases = (
            ("no GATE done", paired_log(done=False)),
            ("duplicate idle reading", paired_log(extra_lines=(
                "GATE idle pane=1 cpu_pct=0.050 seconds=10 pointer_inside=false threads=[]\n",
            ))),
            ("negative cpu", paired_log(idle={
                (0, 10): "-0.050", (0, 30): "0.060",
                (1, 10): "0.050", (1, 30): "0.060",
                (2, 10): "0.050", (2, 30): "0.060",
            })),
            ("cpu not a number", paired_log(idle={
                (0, 10): "fast", (0, 30): "0.060",
                (1, 10): "0.050", (1, 30): "0.060",
                (2, 10): "0.050", (2, 30): "0.060",
            })),
            ("memory not a number", paired_log(open_6s="soon")),
        )
        for name, text in cases:
            with self.subTest(case=name):
                result, records, out, _root = record(text)
                self.assertEqual(result.returncode, 1, text)
                self.assertEqual(records, [])
                self.assertFalse(out.exists())

    def test_record_refuses_duplicate_run_id_and_keeps_the_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            first, out = record_into(tmp, paired_log(), "same-id")
            self.assertEqual(first.returncode, 0, first.stderr)
            before = out.read_text()
            second, _ = record_into(tmp, paired_log(), "same-id")
            self.assertEqual(second.returncode, 1)
            self.assertIn("duplicate", second.stderr + second.stdout)
            self.assertEqual(out.read_text(), before)

    def test_record_refuses_bad_tier_and_empty_run_id(self):
        result, records, out, _root = record(paired_log(), tier="Visible")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(records, [])
        self.assertFalse(out.exists())

        result, records, out, _root = record(paired_log(), run_id="")
        self.assertEqual(result.returncode, 1)
        self.assertFalse(out.exists())

    def test_record_then_judge_end_to_end(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = None
            for index in range(17):
                result, out = record_into(tmp, paired_log(), f"hidden-{index:02}")
                self.assertEqual(result.returncode, 0, result.stderr)
            for index in range(3):
                result, out = record_into(
                    tmp, paired_log(), f"visible-{index:02}", tier="visible"
                )
                self.assertEqual(result.returncode, 0, result.stderr)
            result = cli("judge", "--input", out, "--json")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            payload = json.loads(result.stdout)
            self.assertEqual(payload["decision"], "EligibleForProposal")
            self.assertEqual(payload["summary"]["total_pairs"], 20)


if __name__ == "__main__":
    unittest.main()
