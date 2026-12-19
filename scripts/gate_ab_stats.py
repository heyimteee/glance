#!/usr/bin/env python3
"""Paired A/B regression verdict for a Stage Host gate run (ADR 0014, Decision 2).

Usage:
    gate_ab_stats.py verdict --in RUNS.jsonl [--out VERDICT.json]
                             [--seed N] [--max-pairs N]
    gate_ab_stats.py order --pairs N [--seed S]

Input is JSONL, one repetition per line: {"pair": int, "arm":
"baseline"|"candidate", "order": int, "warmup": bool, "metrics": {...}}.
Warm-up rows are ignored and a pair counts only when it has exactly one
baseline and one candidate non-warm-up row. Certification stays absolute on
the reference host (ADR 0014 Decision 1); this module only decides whether a
candidate is slower or larger than a baseline in the same session, plus a
gross-sanity check against 2.5x the certification budgets.

Standard library only, so it runs under macOS system python3.
"""
import argparse
import json
import math
import random
import statistics
import sys

DEFAULT_SEED = 20261214
DEFAULT_MAX_PAIRS = 60
BOOTSTRAP_ITERATIONS = 10000
MIN_PAIRS = 8
EXACT_WILCOXON_LIMIT = 25

TIME_METRICS = (
    "pane_raster_us",
    "pane_layout_us",
    "pane_build_us",
    "switch_visible_ms",
    "preview_visible_ms",
)
MEMORY_METRIC = "open_first_mb"
# Primary memory metric judged by ratio: open footprint. `close_first_mb` is still computed
# and reported with `primary: false, verdict: "advisory"` (ADR 0014 Amendment 2): its lazy
# release swings 30-84 MB between identical arms on a Stage Host.
MEMORY_METRICS = (MEMORY_METRIC,)
# Difference-judged memory (ADR 0014 amendment 1): live Rust heap growth (KB) from the close
# after the first reopen cycle to the close after the fourth. It sits near 0, so it is compared as
# the paired difference candidate - baseline, not as a ratio. (Footprint growth, close_growth_mb,
# moves by megabytes with lazy release and compression and is reported, not gated.)
DELTA_METRICS = ("close_heap_growth_kb",)
# Per delta metric: (regression at median difference >=, inconclusive at >=).
DELTA_THRESHOLDS = {"close_heap_growth_kb": (512.0, 256.0)}
PRIMARY_METRICS = TIME_METRICS + MEMORY_METRICS + DELTA_METRICS
PRIMARY_SET = frozenset(PRIMARY_METRICS)

# Certification budgets for the gross-sanity check (ADR 0006 / harness budgets).
BUDGETS = {
    "pane_raster_us": 8000,
    "pane_layout_us": 8000,
    "pane_build_us": 8000,
    "switch_visible_ms": 17,
    "preview_visible_ms": 18,
    "open_first_mb": 33,
    "close_first_mb": 29.4,
    "close_heap_growth_kb": 2048,
}
GROSS_SANITY_FACTOR = 2.5

EXIT_CODES = {
    "pass": 0,
    "regression": 1,
    "broken": 3,
    "insufficient": 4,
    "extend": 75,
}


class InputError(ValueError):
    """Malformed or unreadable input; reported as exit code 2."""


# ---------------------------------------------------------------------------
# Input


def _is_int(value):
    return isinstance(value, int) and not isinstance(value, bool)


def _is_number(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return False
    return isinstance(value, int) or math.isfinite(value)


def _normalise_row(row, where):
    if not isinstance(row, dict):
        raise InputError(f"{where}: row is not a JSON object")
    pair = row.get("pair")
    if not _is_int(pair) or pair < 0:
        raise InputError(f"{where}: 'pair' must be a non-negative int")
    arm = row.get("arm")
    if arm not in ("baseline", "candidate"):
        raise InputError(f"{where}: 'arm' must be 'baseline' or 'candidate'")
    warmup = row.get("warmup", False)
    if not isinstance(warmup, bool):
        raise InputError(f"{where}: 'warmup' must be a bool")
    if "order" in row and not _is_int(row["order"]):
        raise InputError(f"{where}: 'order' must be an int")
    metrics = row.get("metrics", {})
    if not isinstance(metrics, dict):
        raise InputError(f"{where}: 'metrics' must be an object")
    for name, value in metrics.items():
        if not _is_number(value):
            raise InputError(f"{where}: metric {name!r} is not a finite number")
    return pair, arm, warmup, dict(metrics)


def parse_rows(rows):
    """Group repetition rows into complete pairs.

    Returns a list, sorted by pair id, of {"pair": id, "baseline": metrics,
    "candidate": metrics}. Warm-up rows are dropped; a pair survives only
    with exactly one baseline and one candidate row.
    """
    grouped = {}
    for index, row in enumerate(rows, 1):
        pair, arm, warmup, metrics = _normalise_row(row, f"row {index}")
        if warmup:
            continue
        arms = grouped.setdefault(pair, {"baseline": [], "candidate": []})
        arms[arm].append(metrics)
    pairs = []
    for pair_id in sorted(grouped):
        arms = grouped[pair_id]
        if len(arms["baseline"]) == 1 and len(arms["candidate"]) == 1:
            pairs.append(
                {
                    "pair": pair_id,
                    "baseline": arms["baseline"][0],
                    "candidate": arms["candidate"][0],
                }
            )
    return pairs


def load_jsonl(path):
    """Read a JSONL runs file into complete pairs (see parse_rows)."""
    rows = []
    try:
        with open(path, encoding="utf-8") as handle:
            lines = handle.readlines()
    except OSError as exc:
        raise InputError(f"cannot read {path}: {exc.strerror or exc}") from exc
    for number, line in enumerate(lines, 1):
        if not line.strip():
            continue
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError as exc:
            raise InputError(f"{path}:{number}: invalid JSON: {exc}") from exc
    try:
        return parse_rows(rows)
    except InputError as exc:
        raise InputError(f"{path}: {exc}") from exc


# ---------------------------------------------------------------------------
# Statistics


def bootstrap_median_ci(ratios, seed=DEFAULT_SEED, iterations=BOOTSTRAP_ITERATIONS):
    """Bootstrap percentile 95% CI of the median of `ratios`.

    Resamples with replacement, `iterations` times, from a fresh
    random.Random(seed) per call, so a metric's CI does not depend on which
    other metrics are present. Percentile indices follow scripts/vsession-ab.py.
    """
    if iterations < 1:
        raise ValueError("iterations must be at least 1")
    if not ratios:
        return [None, None]
    if len(set(ratios)) == 1:
        # Resampling a constant population always yields the same median.
        value = ratios[0]
        return [value, value]
    rng = random.Random(seed)
    size = len(ratios)
    medians = []
    for _ in range(iterations):
        medians.append(statistics.median(rng.choices(ratios, k=size)))
    medians.sort()
    low = medians[min(iterations - 1, max(0, int(0.025 * iterations)))]
    high = medians[min(iterations - 1, max(0, int(0.975 * iterations) - 1))]
    return [low, high]


def _ranks_and_ties(values):
    """Average ranks (1-based) of `values`, plus the tie group sizes."""
    order = sorted(range(len(values)), key=lambda i: values[i])
    ranks = [0.0] * len(values)
    tie_sizes = []
    start = 0
    while start < len(order):
        end = start
        while end + 1 < len(order) and values[order[end + 1]] == values[order[start]]:
            end += 1
        average = (start + end + 2) / 2.0
        for position in range(start, end + 1):
            ranks[order[position]] = average
        tie_sizes.append(end - start + 1)
        start = end + 1
    return ranks, tie_sizes


def _wilcoxon_exact_p(diffs, ranks):
    """Exact two-sided p by DP over subset sums of doubled ranks.

    Doubling turns half-integer average ranks into integers, so the DP below
    counts every sign assignment exactly. The two-sided p is twice the tail
    at or beyond the smaller of W+ and W-, capped at 1.
    """
    doubled = [int(round(2 * rank)) for rank in ranks]
    total = sum(doubled)
    positive = sum(d for d, diff in zip(doubled, diffs) if diff > 0)
    smaller = min(positive, total - positive)
    counts = [0] * (total + 1)
    counts[0] = 1
    for rank in doubled:
        for subtotal in range(total - rank, -1, -1):
            if counts[subtotal]:
                counts[subtotal + rank] += counts[subtotal]
    tail = sum(counts[: smaller + 1])
    return min(1.0, 2.0 * tail / (2 ** len(diffs)))


def _wilcoxon_normal_p(diffs, ranks, tie_sizes):
    """Normal approximation with tie and continuity corrections."""
    size = len(diffs)
    positive = sum(rank for rank, diff in zip(ranks, diffs) if diff > 0)
    mean = size * (size + 1) / 4.0
    variance = size * (size + 1) * (2 * size + 1) / 24.0
    variance -= sum(t ** 3 - t for t in tie_sizes) / 48.0
    if variance <= 0:
        return 1.0
    deviation = abs(positive - mean) - 0.5  # continuity correction
    if deviation <= 0:
        return 1.0
    z_score = deviation / math.sqrt(variance)
    return min(1.0, max(0.0, math.erfc(z_score / math.sqrt(2.0))))


def wilcoxon_p(diffs, exact_limit=EXACT_WILCOXON_LIMIT):
    """Two-sided Wilcoxon signed-rank p for `diffs` (zero diffs dropped).

    Exact (dynamic programming) for n <= `exact_limit`, normal approximation
    otherwise. Pass exact_limit=0 to force the approximation on small n.
    """
    if exact_limit < 0:
        raise ValueError("exact_limit must be at least 0")
    nonzero = []
    for diff in diffs:
        if not _is_number(diff):
            raise ValueError("diffs must be finite numbers")
        if diff != 0:
            nonzero.append(float(diff))
    if not nonzero:
        return 1.0
    ranks, tie_sizes = _ranks_and_ties([abs(diff) for diff in nonzero])
    if len(nonzero) <= exact_limit:
        return _wilcoxon_exact_p(nonzero, ranks)
    return _wilcoxon_normal_p(nonzero, ranks, tie_sizes)


def _log_diffs(ratios):
    """log(ratio) per pair; non-positive ratios have no finite log and are
    left out of the signed-rank test (they still count for the median ratio,
    its CI and the delta)."""
    return [math.log(ratio) for ratio in ratios if ratio > 0]


# ---------------------------------------------------------------------------
# Per-metric verdicts (ADR 0014)


def time_metric_verdict(median_ratio, ci95, p_value):
    if median_ratio >= 1.10 and ci95[0] > 1.00 and p_value < 0.05:
        return "regression"
    if median_ratio >= 1.05 or (
        ci95[0] <= 1.00 <= ci95[1] and median_ratio >= 1.10
    ):
        return "inconclusive"
    return "pass"


def memory_metric_verdict(median_ratio, median_delta, ci95, p_value):
    """Ratio/delta memory rule with the Amendment 2 significance guard.

    A regression requires the effect-size thresholds, a CI above 1.00 and Wilcoxon
    p < 0.05. A borderline non-significant result stays inconclusive so the run extends to
    60 pairs instead of silently passing.
    """
    if (
        median_ratio >= 1.05
        and median_delta >= 1.5
        and ci95[0] > 1.00
        and p_value < 0.05
    ):
        return "regression"
    if median_ratio >= 1.025 and median_delta >= 0.75:
        return "inconclusive"
    return "pass"


def delta_metric_verdict(median_delta, ci95, p_value, thresholds=(512.0, 256.0)):
    """Growth judged by the paired difference: a consistent extra growth of at least the
    regression threshold against the baseline, with CI95 above 0 and p < 0.05."""
    regression, inconclusive = thresholds
    if median_delta >= regression and ci95[0] > 0.0 and p_value < 0.05:
        return "regression"
    if median_delta >= inconclusive:
        return "inconclusive"
    return "pass"


def _delta_record(metric, pairs, seed, iterations):
    deltas = []
    baselines = []
    candidates = []
    for pair in pairs:
        b = pair["baseline"].get(metric)
        c = pair["candidate"].get(metric)
        if b is None or c is None:
            continue
        baselines.append(b)
        candidates.append(c)
        deltas.append(c - b)
    if not deltas:
        return _empty_record(True)
    median_delta = statistics.median(deltas)
    ci95 = bootstrap_median_ci(deltas, seed=seed, iterations=iterations)
    p_value = wilcoxon_p(deltas)
    candidate_median = statistics.median(candidates)
    if candidate_median > GROSS_SANITY_FACTOR * BUDGETS[metric]:
        verdict = "broken"
    elif len(deltas) < MIN_PAIRS:
        verdict = "insufficient"
    else:
        verdict = delta_metric_verdict(median_delta, ci95, p_value, DELTA_THRESHOLDS[metric])
    return {
        "primary": True,
        "kind": "delta",
        "n_pairs": len(deltas),
        "baseline_median": statistics.median(baselines),
        "candidate_median": candidate_median,
        "median_ratio": None,
        "ci95": ci95,
        "wilcoxon_p": p_value,
        "median_delta": median_delta,
        "verdict": verdict,
    }


def _metric_values(pairs, metric):
    """(baselines, candidates, ratios, deltas) over pairs with both arms.

    Pairs with baseline <= 0 are skipped for that metric, except that
    ms metrics with both arms at 0 get ratio 1.0.
    """
    baselines = []
    candidates = []
    ratios = []
    deltas = []
    for pair in pairs:
        baseline_metrics = pair["baseline"]
        candidate_metrics = pair["candidate"]
        if metric not in baseline_metrics or metric not in candidate_metrics:
            continue
        baseline = baseline_metrics[metric]
        candidate = candidate_metrics[metric]
        if baseline <= 0:
            if baseline == 0 and candidate == 0 and metric.endswith("_ms"):
                ratio = 1.0
            else:
                continue
        else:
            ratio = candidate / baseline
        baselines.append(baseline)
        candidates.append(candidate)
        ratios.append(ratio)
        deltas.append(candidate - baseline)
    return baselines, candidates, ratios, deltas


def _empty_record(primary):
    return {
        "primary": primary,
        "n_pairs": 0,
        "baseline_median": None,
        "candidate_median": None,
        "median_ratio": None,
        "ci95": [None, None],
        "wilcoxon_p": None,
        "median_delta": None,
        "verdict": "insufficient" if primary else "advisory",
    }


def _metric_record(metric, pairs, seed, iterations):
    if metric in DELTA_METRICS:
        return _delta_record(metric, pairs, seed, iterations)
    primary = metric in PRIMARY_SET
    baselines, candidates, ratios, deltas = _metric_values(pairs, metric)
    if not ratios:
        return _empty_record(primary)
    baseline_median = statistics.median(baselines)
    candidate_median = statistics.median(candidates)
    median_ratio = statistics.median(ratios)
    median_delta = statistics.median(deltas)
    ci95 = bootstrap_median_ci(ratios, seed=seed, iterations=iterations)
    p_value = wilcoxon_p(_log_diffs(ratios))

    if primary and candidate_median > GROSS_SANITY_FACTOR * BUDGETS[metric]:
        verdict = "broken"
    elif not primary:
        verdict = "advisory"
    elif len(ratios) < MIN_PAIRS:
        verdict = "insufficient"
    elif metric in MEMORY_METRICS:
        verdict = memory_metric_verdict(
            median_ratio, median_delta, ci95, p_value
        )
    else:
        verdict = time_metric_verdict(median_ratio, ci95, p_value)
    return {
        "primary": primary,
        "n_pairs": len(ratios),
        "baseline_median": baseline_median,
        "candidate_median": candidate_median,
        "median_ratio": median_ratio,
        "ci95": ci95,
        "wilcoxon_p": p_value,
        "median_delta": median_delta,
        "verdict": verdict,
    }


def evaluate_pairs(pairs, seed=DEFAULT_SEED, max_pairs=DEFAULT_MAX_PAIRS,
                   iterations=BOOTSTRAP_ITERATIONS):
    """Full verdict dict for complete `pairs` (see parse_rows).

    Extension rule: an inconclusive primary metric extends the run while the
    run's pair count is below `max_pairs`; at or beyond it the metric is
    relabelled "inconclusive-final" and decided as a pass overall.
    """
    if max_pairs < 1:
        raise ValueError("max_pairs must be at least 1")
    discovered = sorted(
        {
            name
            for pair in pairs
            for arm in ("baseline", "candidate")
            for name in pair[arm]
        }
    )
    ordered = list(PRIMARY_METRICS) + [m for m in discovered if m not in PRIMARY_SET]
    metrics = {}
    for name in ordered:
        metrics[name] = _metric_record(name, pairs, seed, iterations)

    primary_records = [metrics[name] for name in PRIMARY_METRICS]
    if len(pairs) >= max_pairs:
        for record in primary_records:
            if record["verdict"] == "inconclusive":
                record["verdict"] = "inconclusive-final"

    verdicts = [record["verdict"] for record in primary_records]
    if "broken" in verdicts:
        overall = "broken"
    elif "insufficient" in verdicts:
        overall = "insufficient"
    elif "regression" in verdicts:
        overall = "regression"
    elif "inconclusive" in verdicts:
        overall = "extend"
    else:
        overall = "pass"
    return {
        "overall": overall,
        "pairs": len(pairs),
        "seed": seed,
        "metrics": metrics,
    }


# ---------------------------------------------------------------------------
# Arm order


def arm_order(pairs, seed=DEFAULT_SEED):
    """ABBA order: the first arm alternates every pair.

    random.Random(seed) decides only which arm is first in pair 0; later
    pairs alternate, so the arms are balanced to within one pair.
    """
    if pairs < 0:
        raise ValueError("pairs must be at least 0")
    first = random.Random(seed).choice(["candidate", "baseline"])
    second = "baseline" if first == "candidate" else "candidate"
    return [
        {"pair": index, "first": first if index % 2 == 0 else second}
        for index in range(pairs)
    ]


# ---------------------------------------------------------------------------
# CLI


def _format(value):
    if value is None:
        return "-"
    if isinstance(value, float):
        return f"{value:.4g}"
    return str(value)


def print_table(result):
    print(f"overall: {result['overall']}  pairs={result['pairs']}  seed={result['seed']}")
    print(
        f"{'metric':24} {'n':>4} {'baseline':>12} {'candidate':>12} "
        f"{'ratio':>8} {'ci95':>20} {'p':>8}  verdict"
    )
    for name, record in result["metrics"].items():
        ci95 = f"[{_format(record['ci95'][0])}, {_format(record['ci95'][1])}]"
        print(
            f"{name:24} {record['n_pairs']:>4} "
            f"{_format(record['baseline_median']):>12} "
            f"{_format(record['candidate_median']):>12} "
            f"{_format(record['median_ratio']) if record.get('kind') != 'delta' else ('d' + _format(record['median_delta'])):>8} {ci95:>20} "
            f"{_format(record['wilcoxon_p']):>8}  {record['verdict']}"
        )


def _cmd_verdict(args):
    pairs = load_jsonl(args.input)
    result = evaluate_pairs(pairs, seed=args.seed, max_pairs=args.max_pairs)
    print_table(result)
    if args.out:
        try:
            with open(args.out, "w", encoding="utf-8") as handle:
                json.dump(result, handle, indent=2, sort_keys=True)
                handle.write("\n")
        except OSError as exc:
            raise InputError(
                f"cannot write {args.out}: {exc.strerror or exc}"
            ) from exc
    return EXIT_CODES[result["overall"]]


def main(argv=None):
    parser = argparse.ArgumentParser(
        prog="gate_ab_stats.py",
        description="Paired A/B regression verdict for a Stage Host gate run "
        "(ADR 0014, Decision 2).",
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    verdict_parser = subparsers.add_parser(
        "verdict", help="evaluate a JSONL runs file"
    )
    verdict_parser.add_argument("--in", dest="input", required=True,
                                help="JSONL runs file")
    verdict_parser.add_argument("--out", default=None,
                                help="also write the JSON verdict here")
    verdict_parser.add_argument("--seed", type=int, default=DEFAULT_SEED)
    verdict_parser.add_argument("--max-pairs", type=int,
                                default=DEFAULT_MAX_PAIRS)

    order_parser = subparsers.add_parser(
        "order", help="print the ABBA arm order as JSON lines"
    )
    order_parser.add_argument("--pairs", type=int, required=True)
    order_parser.add_argument("--seed", type=int, default=DEFAULT_SEED)

    args = parser.parse_args(argv)
    try:
        if args.command == "verdict":
            if args.max_pairs < 1:
                parser.error("--max-pairs must be at least 1")
            return _cmd_verdict(args)
        if args.command == "order":
            if args.pairs < 0:
                parser.error("--pairs must be at least 0")
            for record in arm_order(args.pairs, seed=args.seed):
                print(json.dumps(record))
            return 0
    except InputError as exc:
        print(f"gate_ab_stats: error: {exc}", file=sys.stderr)
        return 2
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
