//! #173 one-minute visible run planner & 5-vs-5 disturbance comparator.
//!
//! The planner is dormant by default: serial ordering, 30s quiet window, latency
//! strictly solo, ADR 0006 ceilings unchanged, Notch `Settled` preserved, dormant
//! readings needing no window. Short countdown (5s) and side-by-side Phase 3 are
//! opt-ins; side-by-side additionally needs explicit comparator eligibility.
//! The comparator is fail-closed and its inputs carry ceiling verdicts explicitly:
//! a missing verdict is a disturbance, never a pass.

use glance_gate::visible_parallel::{
    AWAY_TARGET_MAX_SECS, AWAY_TARGET_MIN_SECS, CeilingVerdicts, DEFAULT_QUIET_SECONDS,
    DisturbanceKind, IDLE_CPU_DISTURBANCE_THRESHOLD_PCT, LATENCY_DISTURBANCE_THRESHOLD_MS,
    MEMORY_DISTURBANCE_THRESHOLD_MB, MIN_COMPARISON_RUNS, PHASE3_SERIAL_OR_PARALLEL_TASKS,
    SETTINGS_LATENCY_SOLO_TASKS, SHORT_COUNTDOWN_SECONDS, SHORT_QUIET_SECONDS, VisiblePhase,
    VisibleRunMetrics, VisibleScheduleDecision, VisibleScheduleOptions, build_visible_schedule,
    compare_serial_vs_side_by_side,
};

fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 1e-9
}

/// One baseline run inside every ceiling, settled, 80s away wall time.
fn base_run() -> VisibleRunMetrics {
    VisibleRunMetrics {
        settings_open_ms: 10.0,
        settings_first_frame_ms: 12.0,
        settings_memory_open_mb: 26.0,
        settings_close10_mb: 24.0,
        settings_graphics_mb: 0.0,
        settings_idle_cpu_max_pct: 0.04,
        notch_expanded_mb: 40.0,
        notch_compact_mb: 30.0,
        notch_settled_ok: true,
        away_wall_secs: 80.0,
        ceiling_verdicts: CeilingVerdicts::all_passing(),
    }
}

fn identical(n: usize) -> Vec<VisibleRunMetrics> {
    vec![base_run(); n]
}

fn disturbances(
    decision: &VisibleScheduleDecision,
) -> &[glance_gate::visible_parallel::DisturbedMetric] {
    decision.report().disturbances.as_slice()
}

fn has_metric_kind(
    decision: &VisibleScheduleDecision,
    metric: &str,
    kind: DisturbanceKind,
) -> bool {
    disturbances(decision)
        .iter()
        .any(|d| d.metric == metric && d.kind == kind)
}

#[test]
fn constants_pin_the_brief_exactly() {
    assert_eq!(DEFAULT_QUIET_SECONDS, 30);
    assert_eq!(SHORT_QUIET_SECONDS, 5);
    assert_eq!(SHORT_COUNTDOWN_SECONDS, 5);
    assert_eq!(MIN_COMPARISON_RUNS, 5);
    assert_eq!(MEMORY_DISTURBANCE_THRESHOLD_MB, 0.5);
    assert_eq!(LATENCY_DISTURBANCE_THRESHOLD_MS, 5.0);
    assert_eq!(IDLE_CPU_DISTURBANCE_THRESHOLD_PCT, 0.05);
    assert_eq!(AWAY_TARGET_MIN_SECS, 55.0);
    assert_eq!(AWAY_TARGET_MAX_SECS, 100.0);
    assert!(SETTINGS_LATENCY_SOLO_TASKS.contains(&"settings_first_frame_latency"));
    assert!(PHASE3_SERIAL_OR_PARALLEL_TASKS.contains(&"notch_memory"));
    assert!(
        !PHASE3_SERIAL_OR_PARALLEL_TASKS
            .iter()
            .any(|task| task.contains("latency"))
    );
}

// ---------------------------------------------------------------- schedule

#[test]
fn default_schedule_is_serial_30s_solo_latency_with_all_invariants() {
    let schedule = build_visible_schedule(VisibleScheduleOptions::default());
    assert_eq!(schedule.quiet_seconds, 30);
    assert!(!schedule.short_countdown_approved);
    assert!(!schedule.allow_side_by_side);
    assert!(!schedule.eligible_for_side_by_side);
    assert!(!schedule.side_by_side_active);
    assert!(schedule.ceilings_unchanged);
    assert!(schedule.notch_settled_preserved);
    assert!(!schedule.dormant_needs_window);
    assert_eq!(schedule.phases.len(), 3);
    assert_eq!(
        schedule.phases[0],
        VisiblePhase::Countdown { quiet_seconds: 30 }
    );
    assert_eq!(schedule.phases[1], VisiblePhase::SettingsLatencySolo);
    assert!(schedule.phases[1].is_solo());
    assert!(!schedule.phases[1].is_parallel());
    match schedule.phases[2] {
        VisiblePhase::NotchMemoryAndSettingsSideBySide {
            parallel,
            dormant_needs_window,
            notch_settled_preserved,
        } => {
            assert!(!parallel, "default must keep Phase 3 strictly serial");
            assert!(!dormant_needs_window);
            assert!(notch_settled_preserved);
        }
        other => panic!("expected Phase 3, got {other:?}"),
    }
}

#[test]
fn five_second_countdown_only_when_explicitly_approved_never_by_default() {
    let default = build_visible_schedule(VisibleScheduleOptions::default());
    assert_eq!(default.quiet_seconds, DEFAULT_QUIET_SECONDS);

    let approved = build_visible_schedule(VisibleScheduleOptions {
        short_countdown_approved: true,
        ..Default::default()
    });
    assert_eq!(approved.quiet_seconds, SHORT_QUIET_SECONDS);
    assert_eq!(
        approved.phases[0],
        VisiblePhase::Countdown { quiet_seconds: 5 }
    );

    // Side-by-side opt-ins alone never shorten the quiet window.
    let parallel = build_visible_schedule(VisibleScheduleOptions {
        allow_side_by_side: true,
        eligible_for_side_by_side: true,
        ..Default::default()
    });
    assert_eq!(parallel.quiet_seconds, 30);
}

#[test]
fn side_by_side_active_only_when_allowed_and_comparator_eligible() {
    // Eligible but not allowed: serial preserved.
    let eligible_only = build_visible_schedule(VisibleScheduleOptions {
        eligible_for_side_by_side: true,
        ..Default::default()
    });
    assert!(!eligible_only.side_by_side_active);
    assert!(!eligible_only.phases[2].is_parallel());

    // Allowed but eligibility unknown/false: never silently allowed.
    let allowed_only = build_visible_schedule(VisibleScheduleOptions {
        allow_side_by_side: true,
        ..Default::default()
    });
    assert!(allowed_only.allow_side_by_side);
    assert!(!allowed_only.eligible_for_side_by_side);
    assert!(!allowed_only.side_by_side_active);
    assert!(!allowed_only.phases[2].is_parallel());

    // Both explicit inputs: Phase 3 parallel, latency still solo and earlier.
    let both = build_visible_schedule(VisibleScheduleOptions {
        allow_side_by_side: true,
        eligible_for_side_by_side: true,
        ..Default::default()
    });
    assert!(both.side_by_side_active);
    assert!(both.phases[2].is_parallel());
    assert_eq!(both.phases[1], VisiblePhase::SettingsLatencySolo);
    assert!(both.phases[1].is_solo());
    assert!(both.ceilings_unchanged);
    assert!(!both.dormant_needs_window);
}

#[test]
fn phase_tasks_keep_latency_out_of_the_parallel_phase() {
    let schedule = build_visible_schedule(VisibleScheduleOptions {
        allow_side_by_side: true,
        eligible_for_side_by_side: true,
        ..Default::default()
    });
    let solo_tasks = schedule.phases[1].tasks();
    assert_eq!(
        solo_tasks, SETTINGS_LATENCY_SOLO_TASKS,
        "solo phase carries exactly the latency tasks"
    );
    let phase3_tasks = schedule.phases[2].tasks();
    assert_eq!(phase3_tasks, PHASE3_SERIAL_OR_PARALLEL_TASKS);
    for expected in [
        "notch_memory",
        "settings_idle_cpu",
        "settings_close_memory",
        "settings_window_order",
    ] {
        assert!(phase3_tasks.contains(&expected), "{expected}");
    }
    assert!(
        !phase3_tasks.iter().any(|task| task.contains("latency")),
        "latency must never run in the side-by-side phase: {phase3_tasks:?}"
    );
    assert_eq!(schedule.phases[0].tasks(), ["quiet_window"]);
}

// -------------------------------------------------------------- comparator

#[test]
fn identical_five_vs_five_is_eligible_with_zero_deltas_and_reported_away_stats() {
    let decision = compare_serial_vs_side_by_side(&identical(5), &identical(5));
    assert_eq!(
        decision,
        VisibleScheduleDecision::EligibleForSideBySide(decision.report().clone())
    );
    let report = decision.report();
    assert!(report.disturbances.is_empty(), "{report:?}");
    assert_eq!(report.serial_runs, 5);
    assert_eq!(report.side_by_side_runs, 5);
    assert!(report.ceilings_unchanged);
    assert!(report.notch_settled_preserved);
    assert_eq!(report.side_by_side_notch_settled_false, 0);
    assert_eq!(report.serial_notch_settled_false, 0);
    for metric in &report.metrics {
        assert!(close(metric.mean_delta, 0.0), "{metric:?}");
        assert!(close(metric.worst_delta, 0.0), "{metric:?}");
    }
    assert!(close(report.away_wall.serial_mean_secs, 80.0));
    assert!(close(report.away_wall.side_by_side_mean_secs, 80.0));
    assert!(close(report.away_wall.serial_p95_secs, 80.0));
    assert!(close(report.away_wall.side_by_side_mean_delta_secs, 0.0));
    assert!(report.away_wall.serial_mean_in_target);
    assert!(report.away_wall.side_by_side_p95_in_target);
}

#[test]
fn report_covers_every_dispatch_metric_in_order_with_thresholds() {
    let decision = compare_serial_vs_side_by_side(&identical(5), &identical(5));
    let names: Vec<&str> = decision
        .report()
        .metrics
        .iter()
        .map(|metric| metric.metric)
        .collect();
    assert_eq!(
        names,
        [
            "settings_open_ms",
            "settings_first_frame_ms",
            "settings_memory_open_mb",
            "settings_close10_mb",
            "settings_graphics_mb",
            "settings_idle_cpu_max_pct",
            "notch_expanded_mb",
            "notch_compact_mb",
            "away_wall_secs",
        ]
    );
    let by_name = |name: &str| {
        *decision
            .report()
            .metrics
            .iter()
            .find(|metric| metric.metric == name)
            .expect(name)
    };
    assert_eq!(
        by_name("settings_memory_open_mb").threshold,
        Some(MEMORY_DISTURBANCE_THRESHOLD_MB)
    );
    assert_eq!(
        by_name("notch_compact_mb").threshold,
        Some(MEMORY_DISTURBANCE_THRESHOLD_MB)
    );
    assert_eq!(
        by_name("settings_open_ms").threshold,
        Some(LATENCY_DISTURBANCE_THRESHOLD_MS)
    );
    assert_eq!(
        by_name("settings_idle_cpu_max_pct").threshold,
        Some(IDLE_CPU_DISTURBANCE_THRESHOLD_PCT)
    );
    assert_eq!(by_name("away_wall_secs").threshold, None);
    assert_eq!(by_name("settings_open_ms").unit, "ms");
    assert_eq!(by_name("settings_memory_open_mb").unit, "MB");
    assert_eq!(by_name("settings_idle_cpu_max_pct").unit, "%");
    assert_eq!(by_name("away_wall_secs").unit, "s");
}

#[test]
fn fewer_than_five_on_either_side_stays_serial_naming_counts() {
    for (serial_n, sbs_n) in [(4, 5), (5, 4), (0, 0), (4, 4)] {
        let decision = compare_serial_vs_side_by_side(&identical(serial_n), &identical(sbs_n));
        assert!(
            decision.is_stay_serial(),
            "{serial_n}/{sbs_n}: {decision:?}"
        );
        assert!(
            has_metric_kind(
                &decision,
                "comparison_runs",
                DisturbanceKind::InsufficientRuns
            ),
            "{decision:?}"
        );
        let detail = &disturbances(&decision)[0].detail;
        assert!(
            detail.contains(&format!("serial_runs={serial_n}"))
                && detail.contains(&format!("side_by_side_runs={sbs_n}")),
            "{detail}"
        );
    }
}

#[test]
fn memory_mean_and_worst_both_over_threshold_are_each_named_with_exact_deltas() {
    let mut sbs = identical(5);
    for run in &mut sbs {
        run.settings_memory_open_mb = 26.75;
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    let mean = disturbances(&decision)
        .iter()
        .find(|d| d.metric == "settings_memory_open_mb" && d.kind == DisturbanceKind::MeanExceeded)
        .expect("mean disturbance");
    assert!(close(mean.mean_delta.expect("mean"), 0.75), "{mean:?}");
    assert!(close(mean.threshold.expect("threshold"), 0.5));
    let worst = disturbances(&decision)
        .iter()
        .find(|d| d.metric == "settings_memory_open_mb" && d.kind == DisturbanceKind::WorstExceeded)
        .expect("worst disturbance");
    assert!(close(worst.worst_delta.expect("worst"), 0.75), "{worst:?}");
    assert!(!mean.detail.is_empty() && !worst.detail.is_empty());
}

#[test]
fn memory_worst_only_exceedance_fails_naming_only_worst() {
    let mut sbs = identical(5);
    sbs[0].settings_memory_open_mb = 27.0; // worst delta 1.0, mean delta 0.2
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "settings_memory_open_mb",
        DisturbanceKind::WorstExceeded
    ));
    assert!(!has_metric_kind(
        &decision,
        "settings_memory_open_mb",
        DisturbanceKind::MeanExceeded
    ));
}

#[test]
fn memory_mean_only_exceedance_fails_naming_only_mean() {
    // serial_max is high (30) so worst-vs-worst stays small while the mean rises.
    let mut serial = identical(5);
    serial[0].settings_memory_open_mb = 30.0; // serial mean 26.8, max 30
    let mut sbs = identical(5);
    for run in &mut sbs {
        run.settings_memory_open_mb = 27.5; // sbs mean 27.5 (+0.7), max 27.5 (-2.5)
    }
    let decision = compare_serial_vs_side_by_side(&serial, &sbs);
    assert!(decision.is_stay_serial(), "{decision:?}");
    assert!(has_metric_kind(
        &decision,
        "settings_memory_open_mb",
        DisturbanceKind::MeanExceeded
    ));
    assert!(!has_metric_kind(
        &decision,
        "settings_memory_open_mb",
        DisturbanceKind::WorstExceeded
    ));
}

#[test]
fn memory_delta_of_exactly_threshold_passes_both_mean_and_worst() {
    let mut sbs = identical(5);
    for run in &mut sbs {
        run.settings_memory_open_mb = 26.5; // exactly +0.5, not over
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_eligible(), "{decision:?}");
}

#[test]
fn latency_mean_and_worst_exceedance_stay_serial() {
    let mut sbs = identical(5);
    for run in &mut sbs {
        run.settings_first_frame_ms = 18.0; // +6 over baseline 12
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "settings_first_frame_ms",
        DisturbanceKind::MeanExceeded
    ));
    assert!(has_metric_kind(
        &decision,
        "settings_first_frame_ms",
        DisturbanceKind::WorstExceeded
    ));
}

#[test]
fn latency_worst_only_and_exact_threshold_boundary() {
    let mut sbs = identical(5);
    sbs[2].settings_open_ms = 17.0; // worst +7, mean +1.4
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "settings_open_ms",
        DisturbanceKind::WorstExceeded
    ));
    assert!(!has_metric_kind(
        &decision,
        "settings_open_ms",
        DisturbanceKind::MeanExceeded
    ));

    let mut exact = identical(5);
    for run in &mut exact {
        run.settings_open_ms = 15.0; // exactly +5.0
    }
    assert!(compare_serial_vs_side_by_side(&identical(5), &exact).is_eligible());
}

#[test]
fn idle_cpu_mean_and_worst_only_exceedances_stay_serial() {
    let mut mean_sbs = identical(5);
    for run in &mut mean_sbs {
        run.settings_idle_cpu_max_pct = 0.12; // +0.08 over 0.04
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &mean_sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "settings_idle_cpu_max_pct",
        DisturbanceKind::MeanExceeded
    ));

    let mut worst_sbs = identical(5);
    worst_sbs[1].settings_idle_cpu_max_pct = 0.12; // worst +0.08, mean +0.016
    let decision = compare_serial_vs_side_by_side(&identical(5), &worst_sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "settings_idle_cpu_max_pct",
        DisturbanceKind::WorstExceeded
    ));
    assert!(!has_metric_kind(
        &decision,
        "settings_idle_cpu_max_pct",
        DisturbanceKind::MeanExceeded
    ));
}

#[test]
fn idle_cpu_delta_of_exactly_threshold_passes() {
    let mut serial = identical(5);
    for run in &mut serial {
        run.settings_idle_cpu_max_pct = 0.0;
    }
    let mut sbs = identical(5);
    for run in &mut sbs {
        run.settings_idle_cpu_max_pct = 0.05; // exactly +0.05
    }
    assert!(compare_serial_vs_side_by_side(&serial, &sbs).is_eligible());
}

#[test]
fn negative_deltas_are_improvements_not_degradation() {
    let mut sbs = identical(5);
    for run in &mut sbs {
        run.settings_memory_open_mb = 20.0;
        run.settings_first_frame_ms = 5.0;
        run.settings_idle_cpu_max_pct = 0.0;
        run.settings_graphics_mb = 0.0;
        run.away_wall_secs = 60.0;
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_eligible(), "{decision:?}");
    let memory = decision
        .report()
        .metrics
        .iter()
        .find(|metric| metric.metric == "settings_memory_open_mb")
        .expect("memory metric");
    assert!(close(memory.mean_delta, -6.0));
}

#[test]
fn graphics_and_close_and_notch_memory_use_the_memory_threshold() {
    let mut graphics = identical(5);
    for run in &mut graphics {
        run.settings_graphics_mb = 0.75;
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &graphics);
    assert!(has_metric_kind(
        &decision,
        "settings_graphics_mb",
        DisturbanceKind::MeanExceeded
    ));

    let mut close10 = identical(5);
    for run in &mut close10 {
        run.settings_close10_mb = 25.0; // +1.0
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &close10);
    assert!(has_metric_kind(
        &decision,
        "settings_close10_mb",
        DisturbanceKind::MeanExceeded
    ));

    let mut notch = identical(5);
    notch[0].notch_compact_mb = 31.0; // worst +1.0, mean +0.2
    let decision = compare_serial_vs_side_by_side(&identical(5), &notch);
    assert!(has_metric_kind(
        &decision,
        "notch_compact_mb",
        DisturbanceKind::WorstExceeded
    ));

    let mut expanded = identical(5);
    for run in &mut expanded {
        run.notch_expanded_mb = 41.0; // +1.0 mean and worst
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &expanded);
    assert!(has_metric_kind(
        &decision,
        "notch_expanded_mb",
        DisturbanceKind::MeanExceeded
    ));
}

#[test]
fn any_side_by_side_unsettled_notch_stays_serial_even_if_serial_also_unsettled() {
    let mut sbs = identical(5);
    sbs[3].notch_settled_ok = false;
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "notch_settled_ok",
        DisturbanceKind::NotchNotSettled
    ));
    assert_eq!(decision.report().side_by_side_notch_settled_false, 1);

    // Dispatch rule is ANY side-by-side false, even when serial is also false.
    let mut serial = identical(5);
    for run in &mut serial {
        run.notch_settled_ok = false;
    }
    let decision = compare_serial_vs_side_by_side(&serial, &sbs);
    assert!(decision.is_stay_serial(), "{decision:?}");
    assert_eq!(decision.report().serial_notch_settled_false, 5);
    assert!(has_metric_kind(
        &decision,
        "notch_settled_ok",
        DisturbanceKind::NotchNotSettled
    ));
}

#[test]
fn serial_unsettled_alone_does_not_block_when_side_by_side_is_settled() {
    // Pins the dispatch trigger exactly: only side-by-side false stays serial.
    // Serial unsettled is still reported in the counts for visibility.
    let mut serial = identical(5);
    for run in &mut serial {
        run.notch_settled_ok = false;
    }
    let decision = compare_serial_vs_side_by_side(&serial, &identical(5));
    assert_eq!(decision.report().serial_notch_settled_false, 5);
    assert!(decision.is_eligible(), "{decision:?}");
}

#[test]
fn a_single_flipped_ceiling_verdict_stays_serial() {
    let mut sbs = identical(5);
    sbs[1].ceiling_verdicts.settings_memory_open_ok = Some(false);
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "settings_memory_open_ok",
        DisturbanceKind::CeilingVerdictFlip
    ));
    let flip = disturbances(&decision)
        .iter()
        .find(|d| d.kind == DisturbanceKind::CeilingVerdictFlip)
        .expect("flip");
    assert!(flip.detail.contains("serial=true"), "{}", flip.detail);
    assert!(
        flip.detail.contains("side_by_side=false"),
        "{}",
        flip.detail
    );
}

#[test]
fn verdict_flip_is_any_difference_from_unanimous_serial_including_improvement() {
    // Serial unanimously failing a ceiling, side-by-side passing: still a flip
    // of the measured verdict under side-by-side, so fail-closed.
    let mut serial = identical(5);
    for run in &mut serial {
        run.ceiling_verdicts.settings_idle_cpu_ok = Some(false);
    }
    let decision = compare_serial_vs_side_by_side(&serial, &identical(5));
    assert!(decision.is_stay_serial(), "{decision:?}");
    assert!(has_metric_kind(
        &decision,
        "settings_idle_cpu_ok",
        DisturbanceKind::CeilingVerdictFlip
    ));
}

#[test]
fn unanimous_serial_and_side_by_side_verdict_failure_is_not_a_flip() {
    // The comparator judges disturbance from side-by-side, not product pass:
    // both sides fail the same ceiling identically, so no flip.
    let mut serial = identical(5);
    let mut sbs = identical(5);
    for run in serial.iter_mut().chain(sbs.iter_mut()) {
        run.ceiling_verdicts.notch_expanded_ok = Some(false);
    }
    let decision = compare_serial_vs_side_by_side(&serial, &sbs);
    assert!(decision.is_eligible(), "{decision:?}");
}

#[test]
fn mixed_serial_verdicts_are_unstable_and_stay_serial() {
    let mut serial = identical(5);
    serial[0].ceiling_verdicts.settings_graphics_ok = Some(false);
    serial[1].ceiling_verdicts.settings_graphics_ok = Some(false);
    let decision = compare_serial_vs_side_by_side(&serial, &identical(5));
    assert!(decision.is_stay_serial(), "{decision:?}");
    assert!(has_metric_kind(
        &decision,
        "settings_graphics_ok",
        DisturbanceKind::CeilingVerdictUnstable
    ));
}

#[test]
fn missing_ceiling_verdict_on_either_side_is_a_disturbance_never_a_pass() {
    let mut sbs = identical(5);
    sbs[0].ceiling_verdicts.notch_compact_ok = None;
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "notch_compact_ok",
        DisturbanceKind::MissingCeilingVerdict
    ));

    let mut serial = identical(5);
    serial[4].ceiling_verdicts.settings_open_ok = None;
    let decision = compare_serial_vs_side_by_side(&serial, &identical(5));
    assert!(decision.is_stay_serial(), "{decision:?}");
    assert!(has_metric_kind(
        &decision,
        "settings_open_ok",
        DisturbanceKind::MissingCeilingVerdict
    ));
}

#[test]
fn non_finite_or_negative_metrics_are_invalid_disturbances() {
    let mut sbs = identical(5);
    sbs[0].settings_open_ms = f64::NAN;
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    assert!(has_metric_kind(
        &decision,
        "settings_open_ms",
        DisturbanceKind::InvalidMetric
    ));

    let mut sbs = identical(5);
    sbs[0].settings_memory_open_mb = -1.0;
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial(), "{decision:?}");
    assert!(has_metric_kind(
        &decision,
        "settings_memory_open_mb",
        DisturbanceKind::InvalidMetric
    ));
}

#[test]
fn every_disturbed_metric_is_named_in_one_stay_serial_decision() {
    let mut sbs = identical(5);
    for run in &mut sbs {
        run.settings_memory_open_mb = 27.0; // +1.0 memory, mean and worst
        run.settings_open_ms = 20.0; // +10 latency, mean and worst
        run.settings_idle_cpu_max_pct = 0.10; // +0.06 over 0.04, mean and worst
        run.ceiling_verdicts.settings_graphics_ok = Some(false);
    }
    sbs[0].notch_settled_ok = false;
    let decision = compare_serial_vs_side_by_side(&identical(5), &sbs);
    assert!(decision.is_stay_serial());
    for (metric, kind) in [
        ("settings_memory_open_mb", DisturbanceKind::MeanExceeded),
        ("settings_open_ms", DisturbanceKind::MeanExceeded),
        ("settings_idle_cpu_max_pct", DisturbanceKind::MeanExceeded),
        ("settings_graphics_ok", DisturbanceKind::CeilingVerdictFlip),
        ("notch_settled_ok", DisturbanceKind::NotchNotSettled),
    ] {
        assert!(
            has_metric_kind(&decision, metric, kind),
            "missing {metric}/{kind:?} in {:?}",
            disturbances(&decision)
        );
    }
}

#[test]
fn p95_is_nearest_rank_and_away_means_are_reported_exactly() {
    // n=20: nearest-rank p95 is the 19th smallest (index 18).
    let mut serial = Vec::new();
    let mut sbs = Vec::new();
    for index in 0..20 {
        let mut serial_run = base_run();
        serial_run.away_wall_secs = 60.0 + f64::from(index); // 60..=79
        serial.push(serial_run);
        let mut sbs_run = base_run();
        sbs_run.away_wall_secs = 70.0 + f64::from(index); // 70..=89
        sbs.push(sbs_run);
    }
    let decision = compare_serial_vs_side_by_side(&serial, &sbs);
    assert!(decision.is_eligible(), "{decision:?}");
    let away = &decision.report().away_wall;
    assert!(close(away.serial_mean_secs, 69.5), "{away:?}");
    assert!(close(away.side_by_side_mean_secs, 79.5), "{away:?}");
    assert!(close(away.side_by_side_mean_delta_secs, 10.0));
    assert!(close(away.serial_p95_secs, 78.0), "{away:?}");
    assert!(close(away.side_by_side_p95_secs, 88.0), "{away:?}");
    assert!(away.serial_p95_in_target);
    assert!(away.side_by_side_p95_in_target);
}

#[test]
fn p95_with_five_runs_is_the_maximum() {
    let mut serial = identical(5);
    for (run, value) in serial.iter_mut().zip([70.0, 80.0, 90.0, 100.0, 110.0]) {
        run.away_wall_secs = value;
    }
    let decision = compare_serial_vs_side_by_side(&serial, &identical(5));
    assert!(close(decision.report().away_wall.serial_mean_secs, 90.0));
    assert!(close(decision.report().away_wall.serial_p95_secs, 110.0));
    assert!(!decision.report().away_wall.serial_p95_in_target);
    assert!(decision.report().away_wall.serial_mean_in_target);
}

#[test]
fn away_target_is_reported_never_faked_and_does_not_gate_eligibility() {
    // Wall time has no disturbance threshold in the dispatch fail list; the
    // 55..=100s target is reported from the measured values only.
    let mut slow = identical(5);
    for run in &mut slow {
        run.away_wall_secs = 120.0;
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &slow);
    assert!(decision.is_eligible(), "{decision:?}");
    assert!(close(
        decision.report().away_wall.side_by_side_mean_secs,
        120.0
    ));
    assert!(close(
        decision.report().away_wall.side_by_side_p95_secs,
        120.0
    ));
    assert!(!decision.report().away_wall.side_by_side_mean_in_target);
    assert!(!decision.report().away_wall.side_by_side_p95_in_target);
}

#[test]
fn away_below_target_is_reported_out_of_target() {
    let mut fast = identical(5);
    for run in &mut fast {
        run.away_wall_secs = 40.0;
    }
    let decision = compare_serial_vs_side_by_side(&identical(5), &fast);
    assert!(decision.is_eligible(), "{decision:?}");
    assert!(!decision.report().away_wall.side_by_side_mean_in_target);
    assert!(!decision.report().away_wall.side_by_side_p95_in_target);
    assert!(decision.report().away_wall.serial_mean_in_target);
}
