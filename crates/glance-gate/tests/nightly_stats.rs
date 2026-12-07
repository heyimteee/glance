//! The nightly report's 95 % upper bound is an exact one-sided Clopper-Pearson bound,
//! `BetaInv(0.95; failures + 1, runs - failures)`, not the normal approximation and not only
//! the rule of three.

use glance_gate::nightly::upper_95;

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 5e-4,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn the_upper_bound_matches_published_clopper_pearson_values() {
    // One-sided 95 % upper limits from the Clopper-Pearson table (the 90 % two-sided upper
    // column), and `1 - 0.05^(1/n)` for the zero-failure rows.
    close(upper_95(10, 0).expect("10 runs"), 0.2589);
    close(upper_95(10, 1).expect("10 runs"), 0.3942);
    close(upper_95(10, 2).expect("10 runs"), 0.5069);
    close(upper_95(20, 0).expect("20 runs"), 0.1391);
    close(upper_95(100, 0).expect("100 runs"), 0.0295);
    close(upper_95(300, 0).expect("300 runs"), 0.0099);
    close(upper_95(1000, 0).expect("1000 runs"), 0.0030);
}

#[test]
fn the_upper_bound_is_stricter_than_the_rule_of_three() {
    // The rule of three says 3/n; the exact bound is a little lower for zero failures and
    // very different once failures exist. This is why the report carries the exact value.
    let exact = upper_95(300, 0).expect("300 runs");
    assert!(exact < 3.0 / 300.0);
    let one_failure = upper_95(10, 1).expect("10 runs");
    assert!(one_failure > 3.0 / 10.0);
}

#[test]
fn every_result_is_a_failure_and_the_bound_is_one() {
    assert_eq!(upper_95(10, 10), Some(1.0));
}

#[test]
fn no_runs_has_no_bound_and_more_failures_than_runs_is_refused() {
    assert_eq!(upper_95(0, 0), None);
    assert_eq!(upper_95(5, 6), None);
}
