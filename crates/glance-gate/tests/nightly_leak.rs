//! The leak slope is a pure function over (cycle, memory MB) samples. It ignores the warm-up
//! cycles and reports a 95 % confidence interval for the slope. This is trend evidence only: a
//! hidden memory measurement never certifies a ceiling (ADR 0006).

use glance_gate::nightly::leak_slope;

#[test]
fn a_clean_ramp_after_the_warmup_has_that_slope_and_a_tight_interval() {
    let samples: Vec<(u32, f64)> = (0..12)
        .map(|cycle| {
            let memory = if cycle < 2 {
                // Warm-up only: one-time pages, not the leak trend.
                80.0 - f64::from(cycle)
            } else {
                40.0 + 0.5 * f64::from(cycle - 2)
            };
            (cycle, memory)
        })
        .collect();

    let slope = leak_slope(&samples, 2).expect("enough post-warm-up samples");
    assert!((slope.mb_per_cycle - 0.5).abs() < 1e-9);
    assert!((slope.ci_low - 0.5).abs() < 1e-9);
    assert!((slope.ci_high - 0.5).abs() < 1e-9);
    assert_eq!(slope.points, 10);
    assert_eq!(slope.first_cycle, 2);
}

#[test]
fn a_warmup_jump_does_not_become_a_slope_when_the_plateau_is_flat() {
    let samples: Vec<(u32, f64)> = (0..10)
        .map(|cycle| {
            let memory = if cycle < 4 {
                50.0 + f64::from(cycle)
            } else {
                60.0
            };
            (cycle, memory)
        })
        .collect();

    let slope = leak_slope(&samples, 4).expect("enough post-warm-up samples");
    assert!(slope.mb_per_cycle.abs() < 1e-9, "{slope:?}");
    assert!(slope.ci_low.abs() < 1e-9 && slope.ci_high.abs() < 1e-9);
}

#[test]
fn the_interval_brackets_a_noisy_upward_trend_and_excludes_zero() {
    // Memory rises by 1 MB per cycle with a small measurement wobble that is symmetric around
    // the middle cycle, so the constructed slope is exactly 1 MB/cycle. The expected slope
    // comes from the data, not from the estimator.
    let wobble = [0.2, -0.2, 0.1, -0.1, 0.0, 0.0, -0.1, 0.1, -0.2, 0.2];
    let samples: Vec<(u32, f64)> = (0..10)
        .map(|cycle| {
            let i = usize::try_from(cycle).expect("small cycle");
            (cycle, 20.0 + f64::from(cycle) + wobble[i])
        })
        .collect();

    let slope = leak_slope(&samples, 0).expect("enough samples");
    assert!(
        (slope.mb_per_cycle - 1.0).abs() < 1e-9,
        "slope {}",
        slope.mb_per_cycle
    );
    assert!(slope.ci_low > 0.9, "{slope:?}");
    assert!(slope.ci_high < 1.1, "{slope:?}");
    assert!(slope.ci_low > 0.0);
}

#[test]
fn too_few_samples_or_no_cycles_has_no_slope() {
    assert_eq!(leak_slope(&[], 0), None);
    assert_eq!(leak_slope(&[(0, 10.0), (1, 11.0)], 0), None);
    assert_eq!(leak_slope(&[(0, 10.0), (1, 11.0), (2, 12.0)], 2), None);
    assert_eq!(leak_slope(&[(5, 10.0), (5, 11.0), (5, 12.0)], 0), None);
}

#[test]
fn unsorted_samples_are_ordered_by_cycle() {
    let samples = vec![(3, 13.0), (0, 10.0), (2, 12.0), (1, 11.0), (4, 14.0)];
    let slope = leak_slope(&samples, 0).expect("enough samples");
    assert!((slope.mb_per_cycle - 1.0).abs() < 1e-9, "{slope:?}");
}
