#!/usr/bin/env python3
"""Tests for scripts/gate_ab_stats.py (ADR 0014, Decision 2).

Covers the seeded bootstrap CI of the median ratio, the Wilcoxon signed-rank
p-value (exact and normal approximation), the time/memory verdict rules, the
one-time extension to --max-pairs, the gross-sanity and minimum-data rules,
the CLI exit codes, and the balanced ABBA `order` output.
"""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/gate_ab_stats.py"

sys.path.insert(0, str(ROOT / "scripts"))
import gate_ab_stats as gab  # noqa: E402

BASE = {
    "pane_raster_us": 6000,
    "pane_layout_us": 5000,
    "pane_build_us": 4000,
    "pane_raster_cpu_us": 5200,
    "pane_layout_cpu_us": 4800,
    "pane_build_cpu_us": 3800,
    "switch_visible_ms": 10,
    "switch_commit_ms": 9,
    "preview_visible_ms": 12,
    "open_first_mb": 33.0,
    "close_first_mb": 24.0,
    "close_heap_growth_kb": 40.0,
}


def make_rows(n_pairs, transform=None):
    """Baseline/candidate rows; both arms share a per-pair scale, then
    `transform(baseline, candidate, index)` may mutate the candidate copy."""
    rows = []
    for index in range(n_pairs):
        scale = 1 + ((index % 5) - 2) * 0.02
        baseline = {name: value * scale for name, value in BASE.items()}
        candidate = dict(baseline)
        if transform is not None:
            transform(baseline, candidate, index)
        rows.append(
            {"pair": index, "arm": "baseline", "order": 0,
             "warmup": False, "metrics": baseline}
        )
        rows.append(
            {"pair": index, "arm": "candidate", "order": 1,
             "warmup": False, "metrics": candidate}
        )
    return rows


def scaled(metric, factor, noise_cycle=(1.0,)):
    def apply(baseline, candidate, index):
        candidate[metric] = (
            baseline[metric] * factor * noise_cycle[index % len(noise_cycle)]
        )

    return apply


def combined(*transforms):
    def apply(baseline, candidate, index):
        for transform in transforms:
            transform(baseline, candidate, index)

    return apply


class WilcoxonTest(unittest.TestCase):
    def test_all_positive_n10_matches_reference(self):
        diffs = [float(i) for i in range(1, 11)]
        self.assertAlmostEqual(gab.wilcoxon_p(diffs), 2 / 1024, places=12)
        self.assertAlmostEqual(
            gab.wilcoxon_p([-d for d in diffs]), 2 / 1024, places=12
        )

    def test_zero_differences_are_dropped(self):
        self.assertEqual(gab.wilcoxon_p([0.0, 0.0, -0.0]), 1.0)
        with_zeros = gab.wilcoxon_p([0.0, 2.0, -1.0, 0.0, 2.0])
        without = gab.wilcoxon_p([2.0, -1.0, 2.0])
        self.assertAlmostEqual(with_zeros, without, places=12)

    def test_ties_use_average_ranks(self):
        # Three equal magnitudes: every sign split is one of 8, p = 2/8.
        self.assertAlmostEqual(gab.wilcoxon_p([1.0, 1.0, 1.0]), 0.25, places=12)
        # Ranks 2.5, 1, 2.5 with W- = 1: subsets of doubled ranks {5, 2, 5}
        # at or below 2 are {} and {2}, so p = 2 * 2/8 = 0.5.
        self.assertAlmostEqual(gab.wilcoxon_p([2.0, -1.0, 2.0]), 0.5, places=12)

    def test_exact_and_normal_agree_near_n25(self):
        for size in (25, 26):
            with self.subTest(size=size):
                diffs = [
                    float(i) if i % 2 == 1 else -float(i)
                    for i in range(1, size + 1)
                ]
                exact = gab.wilcoxon_p(diffs, exact_limit=10 ** 9)
                approx = gab.wilcoxon_p(diffs, exact_limit=0)
                self.assertLess(
                    abs(exact - approx), 0.05, (size, exact, approx)
                )
                self.assertGreater(exact, 0.5)

    def test_n_above_25_uses_normal_by_default(self):
        diffs = [float(i) for i in range(1, 27)]
        self.assertAlmostEqual(
            gab.wilcoxon_p(diffs),
            gab.wilcoxon_p(diffs, exact_limit=0),
            places=12,
        )
        self.assertLess(gab.wilcoxon_p(diffs), 0.001)


class BootstrapTest(unittest.TestCase):
    def test_deterministic_for_a_fixed_seed(self):
        ratios = [0.90, 0.95, 1.0, 1.05, 1.10, 1.15, 1.20, 1.25]
        first = gab.bootstrap_median_ci(ratios, seed=42, iterations=2000)
        second = gab.bootstrap_median_ci(ratios, seed=42, iterations=2000)
        self.assertEqual(first, second)
        self.assertLessEqual(first[0], 1.05)
        self.assertLessEqual(1.05, first[1])

    def test_constant_ratios_collapse_the_ci(self):
        self.assertEqual(
            gab.bootstrap_median_ci([1.1] * 24, seed=1), [1.1, 1.1]
        )

    def test_empty_ratios_have_no_ci(self):
        self.assertEqual(gab.bootstrap_median_ci([]), [None, None])


class VerdictRulesTest(unittest.TestCase):
    def test_time_threshold_edges(self):
        self.assertEqual(
            gab.time_metric_verdict(1.10, [1.01, 1.20], 0.049), "regression"
        )
        self.assertEqual(
            gab.time_metric_verdict(1.10, [1.00, 1.20], 0.01), "inconclusive"
        )
        self.assertEqual(
            gab.time_metric_verdict(1.10, [1.01, 1.20], 0.05), "inconclusive"
        )
        self.assertEqual(
            gab.time_metric_verdict(1.05, [0.90, 1.20], 0.5), "inconclusive"
        )
        self.assertEqual(
            gab.time_metric_verdict(1.049, [0.90, 1.20], 0.5), "pass"
        )

    def test_memory_threshold_edges(self):
        self.assertEqual(
            gab.memory_metric_verdict(1.05, 1.5, [1.01, 1.20], 0.049),
            "regression",
        )
        self.assertEqual(
            gab.memory_metric_verdict(1.05, 1.49, [1.01, 1.20], 0.049),
            "inconclusive",
        )
        self.assertEqual(
            gab.memory_metric_verdict(1.05, 1.5, [1.00, 1.20], 0.049),
            "inconclusive",
        )
        self.assertEqual(
            gab.memory_metric_verdict(1.025, 0.75, [0.99, 1.20], 0.049),
            "inconclusive",
        )
        self.assertEqual(
            gab.memory_metric_verdict(1.024, 2.0, [0.99, 1.20], 0.049), "pass"
        )

    def test_open_first_mb_requires_wilcoxon_significance(self):
        self.assertIn("open_first_mb", gab.PRIMARY_SET)
        self.assertEqual(
            gab.memory_metric_verdict(1.05, 1.5, [1.01, 1.20], 0.05264),
            "inconclusive",
        )
        self.assertEqual(
            gab.memory_metric_verdict(1.05, 1.5, [1.01, 1.20], 0.0499),
            "regression",
        )


class GateAbStatsCliTest(unittest.TestCase):
    def run_verdict(self, rows, *extra_args):
        with tempfile.TemporaryDirectory() as tmp:
            runs = Path(tmp) / "runs.jsonl"
            runs.write_text(
                "\n".join(json.dumps(row) for row in rows) + "\n",
                encoding="utf-8",
            )
            out = Path(tmp) / "verdict.json"
            result = subprocess.run(
                [
                    sys.executable, str(SCRIPT), "verdict",
                    "--in", str(runs), "--out", str(out), *extra_args,
                ],
                capture_output=True, text=True, check=False,
            )
            data = (
                json.loads(out.read_text(encoding="utf-8"))
                if out.exists()
                else None
            )
            return result, data

    def test_identical_arms_pass(self):
        result, data = self.run_verdict(make_rows(24))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(data["overall"], "pass")
        self.assertEqual(data["pairs"], 24)
        self.assertEqual(data["seed"], gab.DEFAULT_SEED)
        record = data["metrics"]["pane_raster_us"]
        self.assertEqual(record["verdict"], "pass")
        self.assertEqual(record["median_ratio"], 1.0)
        self.assertEqual(record["wilcoxon_p"], 1.0)
        self.assertEqual(record["ci95"], [1.0, 1.0])
        self.assertIn("pane_raster_us", result.stdout)
        self.assertIn("overall: pass", result.stdout)

    def test_constant_15_percent_slowdown_with_noise_is_regression(self):
        rows = make_rows(
            24, scaled("pane_raster_us", 1.15, (0.95, 1.0, 1.05))
        )
        result, data = self.run_verdict(rows)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(data["overall"], "regression")
        record = data["metrics"]["pane_raster_us"]
        self.assertEqual(record["verdict"], "regression")
        self.assertAlmostEqual(record["median_ratio"], 1.15, places=9)
        self.assertGreater(record["ci95"][0], 1.0)
        self.assertLess(record["wilcoxon_p"], 0.05)

    def test_bootstrap_ci_is_deterministic_through_the_cli(self):
        rows = make_rows(
            24, scaled("pane_raster_us", 1.15, (0.95, 1.0, 1.05))
        )
        _, first = self.run_verdict(rows)
        _, second = self.run_verdict(rows)
        self.assertEqual(first, second)

    def test_7_percent_slowdown_extends_at_24_and_is_decided_at_60(self):
        transform = scaled("pane_raster_us", 1.07, (0.98, 1.0, 1.02))
        result, data = self.run_verdict(make_rows(24, transform))
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertEqual(data["overall"], "extend")
        self.assertEqual(
            data["metrics"]["pane_raster_us"]["verdict"], "inconclusive"
        )

        result, data = self.run_verdict(make_rows(60, transform))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(data["overall"], "pass")
        self.assertEqual(
            data["metrics"]["pane_raster_us"]["verdict"], "inconclusive-final"
        )

    def test_max_pairs_parameter_decides_inconclusive(self):
        rows = make_rows(
            24, scaled("pane_raster_us", 1.07, (0.98, 1.0, 1.02))
        )
        result, data = self.run_verdict(rows, "--max-pairs", "24")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(data["overall"], "pass")
        self.assertEqual(
            data["metrics"]["pane_raster_us"]["verdict"], "inconclusive-final"
        )

    def test_memory_plus_2mb_is_regression(self):
        def add_2mb(baseline, candidate, index):
            candidate["open_first_mb"] = baseline["open_first_mb"] + 2.0

        result, data = self.run_verdict(make_rows(24, add_2mb))
        self.assertEqual(result.returncode, 1, result.stderr)
        record = data["metrics"]["open_first_mb"]
        self.assertEqual(record["verdict"], "regression")
        self.assertAlmostEqual(record["median_delta"], 2.0, places=9)

    def test_memory_plus_half_mb_passes(self):
        def add_half_mb(baseline, candidate, index):
            candidate["open_first_mb"] = baseline["open_first_mb"] + 0.5

        result, data = self.run_verdict(make_rows(24, add_half_mb))
        self.assertEqual(result.returncode, 0, result.stderr)
        record = data["metrics"]["open_first_mb"]
        self.assertEqual(record["verdict"], "pass")
        self.assertAlmostEqual(record["median_delta"], 0.5, places=9)

    def test_bimodal_close_first_mb_is_advisory_and_does_not_fail_overall(self):
        self.assertNotIn("close_first_mb", gab.PRIMARY_SET)
        self.assertIn("close_heap_growth_kb", gab.PRIMARY_SET)

        def bimodal_close(baseline, candidate, index):
            baseline["close_first_mb"] = 30.0 if index % 2 == 0 else 84.0
            candidate["close_first_mb"] = 84.0 if index % 2 == 0 else 30.0

        result, data = self.run_verdict(make_rows(24, bimodal_close))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(data["overall"], "pass")
        record = data["metrics"]["close_first_mb"]
        self.assertFalse(record["primary"])
        self.assertEqual(record["verdict"], "advisory")
        self.assertEqual(data["metrics"]["open_first_mb"]["verdict"], "pass")
        self.assertEqual(
            data["metrics"]["close_heap_growth_kb"]["verdict"], "pass"
        )

    def test_candidate_above_two_and_a_half_times_budget_is_broken(self):
        def triple_budget(baseline, candidate, index):
            candidate["pane_raster_us"] = 24000  # budget 8000, limit 20000

        result, data = self.run_verdict(make_rows(24, triple_budget))
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertEqual(data["overall"], "broken")
        self.assertEqual(
            data["metrics"]["pane_raster_us"]["verdict"], "broken"
        )

    def test_too_few_pairs_are_insufficient(self):
        result, data = self.run_verdict(make_rows(7))
        self.assertEqual(result.returncode, 4, result.stderr)
        self.assertEqual(data["overall"], "insufficient")
        for name in gab.PRIMARY_METRICS:
            self.assertEqual(data["metrics"][name]["verdict"], "insufficient")
            self.assertEqual(data["metrics"][name]["n_pairs"], 7)

    def test_missing_metric_skips_only_that_metric(self):
        def drop_layout(baseline, candidate, index):
            if index < 4:
                del candidate["pane_layout_us"]

        result, data = self.run_verdict(make_rows(24, drop_layout))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(data["metrics"]["pane_layout_us"]["n_pairs"], 20)
        self.assertEqual(data["metrics"]["pane_raster_us"]["n_pairs"], 24)

    def test_advisory_metric_never_gates(self):
        rows = make_rows(24, scaled("switch_commit_ms", 1.5))
        result, data = self.run_verdict(rows)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(data["overall"], "pass")
        record = data["metrics"]["switch_commit_ms"]
        self.assertFalse(record["primary"])
        self.assertEqual(record["verdict"], "advisory")
        self.assertAlmostEqual(record["median_ratio"], 1.5, places=9)

    def test_both_zero_ms_metric_has_ratio_one(self):
        def both_zero(baseline, candidate, index):
            baseline["switch_visible_ms"] = 0
            candidate["switch_visible_ms"] = 0

        result, data = self.run_verdict(make_rows(24, both_zero))
        self.assertEqual(result.returncode, 0, result.stderr)
        record = data["metrics"]["switch_visible_ms"]
        self.assertEqual(record["n_pairs"], 24)
        self.assertEqual(record["median_ratio"], 1.0)


class PairParsingTest(unittest.TestCase):
    def test_warmup_incomplete_and_duplicate_pairs_do_not_count(self):
        rows = make_rows(12)
        huge = dict(BASE)
        huge["pane_raster_us"] = 10 ** 9
        rows.extend(
            [
                {"pair": 0, "arm": "baseline", "order": 0,
                 "warmup": True, "metrics": dict(huge)},
                {"pair": 0, "arm": "candidate", "order": 1,
                 "warmup": True, "metrics": dict(huge)},
                {"pair": 99, "arm": "baseline", "order": 0,
                 "warmup": False, "metrics": dict(BASE)},
                {"pair": 100, "arm": "baseline", "order": 0,
                 "warmup": False, "metrics": dict(BASE)},
                {"pair": 100, "arm": "baseline", "order": 1,
                 "warmup": False, "metrics": dict(BASE)},
                {"pair": 100, "arm": "candidate", "order": 2,
                 "warmup": False, "metrics": dict(BASE)},
            ]
        )
        pairs = gab.parse_rows(rows)
        self.assertEqual([pair["pair"] for pair in pairs], list(range(12)))
        result = gab.evaluate_pairs(pairs)
        self.assertEqual(result["overall"], "pass")
        self.assertEqual(result["pairs"], 12)

    def test_zero_baseline_is_skipped_for_non_ms_metrics(self):
        def zero_baseline(baseline, candidate, index):
            if index < 4:
                baseline["pane_raster_us"] = 0
                candidate["pane_raster_us"] = 6000

        result = gab.evaluate_pairs(gab.parse_rows(make_rows(24, zero_baseline)))
        record = result["metrics"]["pane_raster_us"]
        self.assertEqual(record["n_pairs"], 20)
        self.assertEqual(result["overall"], "pass")

    def test_malformed_rows_are_rejected(self):
        with self.assertRaises(gab.InputError):
            gab.parse_rows([{"pair": 0, "arm": "sideways", "metrics": {}}])
        with self.assertRaises(gab.InputError):
            gab.parse_rows(
                [{"pair": 0, "arm": "baseline",
                  "metrics": {"pane_raster_us": "fast"}}]
            )


class OrderTest(unittest.TestCase):
    def test_order_alternates_and_is_balanced(self):
        order = gab.arm_order(24, seed=gab.DEFAULT_SEED)
        self.assertEqual([row["pair"] for row in order], list(range(24)))
        firsts = [row["first"] for row in order]
        self.assertEqual(firsts[0], "candidate")
        self.assertEqual(firsts[1], "baseline")
        self.assertEqual(firsts.count("candidate"), 12)
        self.assertEqual(firsts.count("baseline"), 12)

    def test_seed_decides_only_the_first_arm(self):
        flipped = gab.arm_order(3, seed=0)
        self.assertEqual(flipped[0]["first"], "baseline")
        default = gab.arm_order(3, seed=gab.DEFAULT_SEED)
        self.assertEqual(
            [row["first"] for row in flipped],
            ["baseline", "candidate", "baseline"],
        )
        self.assertEqual(
            [row["first"] for row in default],
            ["candidate", "baseline", "candidate"],
        )

    def test_order_cli_prints_json_lines(self):
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "order", "--pairs", "5",
             "--seed", str(gab.DEFAULT_SEED)],
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertEqual([line["pair"] for line in lines], list(range(5)))
        firsts = [line["first"] for line in lines]
        self.assertEqual(firsts.count("candidate"), 3)
        self.assertEqual(firsts.count("baseline"), 2)


class CliErrorTest(unittest.TestCase):
    def run_cli(self, *args):
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args],
            capture_output=True, text=True, check=False,
        )

    def test_missing_input_file_exits_2(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_cli(
                "verdict", "--in", str(Path(tmp) / "missing.jsonl")
            )
        self.assertEqual(result.returncode, 2)
        self.assertIn("cannot read", result.stderr)

    def test_malformed_jsonl_exits_2(self):
        with tempfile.TemporaryDirectory() as tmp:
            runs = Path(tmp) / "runs.jsonl"
            runs.write_text("{not json}\n", encoding="utf-8")
            result = self.run_cli("verdict", "--in", str(runs))
        self.assertEqual(result.returncode, 2)
        self.assertIn("invalid JSON", result.stderr)

    def test_usage_error_exits_2(self):
        result = self.run_cli("verdict")
        self.assertEqual(result.returncode, 2)
        self.assertIn("usage", result.stderr.lower())


if __name__ == "__main__":
    unittest.main()


class CloseHeapGrowthDeltaTests(unittest.TestCase):
    """ADR 0014 amendment 1: live-heap growth over close cycles, judged by the paired difference."""

    def _verdict(self, extra_kb, noise_kb=60.0, seed=3):
        import random as _random
        r = _random.Random(seed)
        rows = []
        for p in range(24):
            for arm in ("baseline", "candidate"):
                growth = r.gauss(40.0, noise_kb) + (extra_kb if arm == "candidate" else 0.0)
                m = dict(BASE)
                m["close_heap_growth_kb"] = growth
                rows.append({"pair": p, "arm": arm, "order": 0 if arm == "baseline" else 1,
                             "warmup": False, "metrics": m})
        return gab.evaluate_pairs(gab.parse_rows(rows), seed=1, max_pairs=24)

    def test_no_extra_growth_passes(self):
        record = self._verdict(0.0)["metrics"]["close_heap_growth_kb"]
        self.assertEqual(record["verdict"], "pass")
        self.assertEqual(record["kind"], "delta")

    def test_the_leak_canary_size_is_a_regression(self):
        # leak-close: 600 KB per close over three measured cycles.
        result = self._verdict(1800.0)
        self.assertEqual(result["metrics"]["close_heap_growth_kb"]["verdict"], "regression")
        self.assertEqual(result["overall"], "regression")

    def test_noise_alone_is_not_a_regression(self):
        record = self._verdict(0.0, noise_kb=300.0)["metrics"]["close_heap_growth_kb"]
        self.assertNotEqual(record["verdict"], "regression")

    def test_growth_far_above_its_budget_is_broken(self):
        record = self._verdict(9000.0)["metrics"]["close_heap_growth_kb"]
        self.assertEqual(record["verdict"], "broken")

    def test_footprint_growth_is_reported_not_gated(self):
        import random as _random
        r = _random.Random(5)
        rows = []
        for p in range(24):
            for arm in ("baseline", "candidate"):
                m = dict(BASE)
                m["close_growth_mb"] = r.gauss(-10.0, 3.0)
                rows.append({"pair": p, "arm": arm, "order": 0, "warmup": False, "metrics": m})
        result = gab.evaluate_pairs(gab.parse_rows(rows), seed=1, max_pairs=24)
        self.assertEqual(result["metrics"]["close_growth_mb"]["verdict"], "advisory")
