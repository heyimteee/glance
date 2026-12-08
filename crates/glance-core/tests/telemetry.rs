use glance_core::ceilings::{MemoryRange, MemoryVerdict};
use glance_core::machine::NotchPhase;
use glance_core::telemetry::{
    BudgetHealth, CURRENT_FOOTPRINT_LABEL, GATE_SETTLE_TOLERANCE_MB, GAUGE_ARTWORK_RGBA,
    GAUGE_SHELF_THUMBNAILS, GateMode, LIFETIME_PEAK_LABEL, MemoryTelemetry, PeakSample,
    ReleaseGateMetrics, SettleSample, StagePeak, StageSettlement, V1MemoryCeilings,
    artwork_rgba_bytes, format_compact_bytes, format_mb, parse_gate_fast_churn_line,
    parse_gate_peak_line, parse_gate_startup_peak_line, set_artwork_rgba_bytes,
    set_shelf_thumbnail_bytes, shelf_thumbnail_bytes,
};

const MIB: u64 = 1024 * 1024;

/// Builds a settlement that satisfies the late-plateau contract for tests unrelated to timing.
fn settled_stage(footprint_mb: f64) -> StageSettlement {
    StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 0,
            footprint_mb,
            presents: 0,
        }),
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb,
                presents: 0,
            },
            SettleSample {
                elapsed_ms: 16_000,
                footprint_mb,
                presents: 0,
            },
        ],
    )
}

/// A clean run at the approved floors: every gate row passes.
fn passing_metrics() -> ReleaseGateMetrics {
    ReleaseGateMetrics {
        deep_dormant_mb: 14.8,
        deep_dormant_warmed_mb: 24.0,
        warm_dormant_mb: 18.2,
        compact_music_mb: 24.5,
        compact_music_settlement: settled_stage(24.5),
        expanded_mb: 33.4,
        expanded_settlement: settled_stage(33.4),
        settings_open_mb: 27.5,
        settings_open_settlement: settled_stage(27.5),
        settings_displayed_mb: Some(26.9),
        settings_open_warm_mb: 27.8,
        settings_open_warm_settlement: settled_stage(27.8),
        settings_idle_no_timer: true,
        settings_host_released: true,
        settings_idle_cpu_pct: 0.00,
        deep_idle_cpu_pct: 0.01,
        warm_idle_cpu_pct: 0.02,
        post_churn_delta_mb: 0.45,
        fd_delta: 0,
        settings_closed_delta_mb: Some(0.20),
        artwork_peak_bytes: 123_904,
        shelf_thumbnails_peak_bytes: 294_912,
    }
}

#[test]
fn v1_memory_ceilings_match_the_approved_ranges_and_classify_budget_health() {
    // The enforced maxima (floor + 5 MB) and the floors (the development goal).
    assert_eq!(V1MemoryCeilings::DEEP_DORMANT_MB, 23.0);
    assert_eq!(V1MemoryCeilings::DEEP_DORMANT_FLOOR_MB, 18.0);
    assert_eq!(V1MemoryCeilings::WARM_DORMANT_MB, 27.0);
    assert_eq!(V1MemoryCeilings::WARM_DORMANT_FLOOR_MB, 22.0);
    assert_eq!(V1MemoryCeilings::COMPACT_MUSIC_MB, 35.0);
    assert_eq!(V1MemoryCeilings::COMPACT_MUSIC_FLOOR_MB, 30.0);
    assert_eq!(V1MemoryCeilings::EXPANDED_MB, 51.0);
    assert_eq!(V1MemoryCeilings::EXPANDED_FLOOR_MB, 46.0);
    assert_eq!(V1MemoryCeilings::WARMED_DEEP_DORMANT_MB, 35.0);
    assert_eq!(V1MemoryCeilings::WARMED_DEEP_DORMANT_FLOOR_MB, 30.0);
    assert_eq!(V1MemoryCeilings::SETTINGS_OPEN_MB, 33.0);
    assert_eq!(V1MemoryCeilings::SETTINGS_OPEN_FLOOR_MB, 28.0);
    assert_eq!(
        V1MemoryCeilings::DEEP_DORMANT_RANGE,
        MemoryRange::new(18.0, 23.0)
    );
    assert_eq!(
        V1MemoryCeilings::EXPANDED_RANGE,
        MemoryRange::new(46.0, 51.0)
    );
    assert_eq!(
        V1MemoryCeilings::SETTINGS_OPEN_RANGE,
        MemoryRange::new(28.0, 33.0)
    );
    assert_eq!(V1MemoryCeilings::IDLE_CPU_PCT, 0.05);
    assert_eq!(V1MemoryCeilings::CHURN_DELTA_MB, 2.0);
    assert_eq!(V1MemoryCeilings::FD_LEAK_MAX, 0);

    // The Memory tab compares against the floor, so what the user sees is unchanged.
    assert_eq!(V1MemoryCeilings::for_phase(NotchPhase::DeepDormant), 18.0);
    assert_eq!(V1MemoryCeilings::for_phase(NotchPhase::WarmDormant), 22.0);
    assert_eq!(V1MemoryCeilings::for_phase(NotchPhase::CompactPill), 30.0);
    assert_eq!(V1MemoryCeilings::for_phase(NotchPhase::ExpandedNotch), 46.0);

    let healthy = MemoryTelemetry {
        footprint_bytes: 14 * MIB,
        phase: NotchPhase::DeepDormant,
        ..MemoryTelemetry::default()
    };
    assert_eq!(healthy.budget_health(), BudgetHealth::Healthy);
    assert_eq!(healthy.active_ceiling_mb(), 18.0);

    let near = MemoryTelemetry {
        footprint_bytes: (16.5 * MIB as f64) as u64,
        phase: NotchPhase::DeepDormant,
        ..MemoryTelemetry::default()
    };
    assert_eq!(near.budget_health(), BudgetHealth::NearLimit);

    let over = MemoryTelemetry {
        footprint_bytes: (18.5 * MIB as f64) as u64,
        phase: NotchPhase::DeepDormant,
        ..MemoryTelemetry::default()
    };
    assert_eq!(over.budget_health(), BudgetHealth::OverBudget);
}

// REG-124: see docs/regressions.md
#[test]
fn settings_open_budget_rates_a_deep_dormant_settings_footprint_healthy() {
    let settings = MemoryTelemetry {
        footprint_bytes: 43 * MIB,
        phase: NotchPhase::DeepDormant,
        ..MemoryTelemetry::default()
    };

    // The notch-phase ceiling sees the visible Settings window as over budget.
    assert_eq!(settings.budget_health(), BudgetHealth::OverBudget);

    // Settings' own Memory tab rates the same footprint against its advisory 55 MB budget.
    let settings_ceiling = V1MemoryCeilings::SETTINGS_BUDGET_MB;
    assert_eq!(
        settings.budget_health_for_ceiling(settings_ceiling),
        BudgetHealth::Healthy
    );
    assert!(
        (settings.ceiling_ratio_for(settings_ceiling) - 43.0 / 55.0).abs() < 1e-9,
        "the Settings-open ratio must use 55 MB, got {}",
        settings.ceiling_ratio_for(settings_ceiling)
    );

    let over = MemoryTelemetry {
        footprint_bytes: (56.0 * MIB as f64) as u64,
        phase: NotchPhase::DeepDormant,
        ..MemoryTelemetry::default()
    };
    assert_eq!(
        over.budget_health_for_ceiling(settings_ceiling),
        BudgetHealth::OverBudget
    );
}

// REG-T176-1: see docs/regressions.md
#[test]
fn release_gate_metrics_evaluate_passes_within_all_v1_ceilings_and_fails_any_breach() {
    let passing = passing_metrics();

    let result = passing.evaluate();
    assert!(result.passed, "expected all checks to pass: {result:?}");
    assert!(result.checks.iter().all(|c| c.passed));
    let md = result.to_markdown_table();
    assert!(md.contains("Deep Dormant"));
    assert!(md.contains("PASS"));
    assert!(!md.contains("FAIL"));

    // A reading between the floor and the maximum passes and is reported above the floor. The
    // row shows both numbers and keeps the machine-readable PASS cell for within rows.
    let mut above_deep = passing.clone();
    above_deep.deep_dormant_mb = 18.5;
    let res = above_deep.evaluate();
    assert!(res.passed, "above-floor deep dormant must pass: {res:?}");
    let evidence = res
        .ranges
        .iter()
        .find(|evidence| evidence.name == "deep_dormant")
        .expect("deep dormant range evidence");
    assert_eq!(evidence.verdict, MemoryVerdict::AboveFloor);
    assert_eq!(
        evidence.gate_line(),
        "GATE_RANGE name=deep_dormant measured_mb=18.50 floor_mb=18.00 max_mb=23.00 over_floor_mb=0.50 verdict=above_floor"
    );
    let md = res.to_markdown_table();
    assert!(
        md.contains("18.50 MB | 18.0-23.0 MB | PASS (above floor)"),
        "the row must show both numbers and the above-floor verdict:\n{md}"
    );

    // Breaching the enforced maximum fails the gate.
    let mut bad_deep = passing.clone();
    bad_deep.deep_dormant_mb = 23.1;
    let res = bad_deep.evaluate();
    assert!(!res.passed);
    assert!(
        res.checks
            .iter()
            .any(|c| !c.passed && c.name.contains("Deep Dormant"))
    );
    assert!(
        res.ranges
            .iter()
            .any(|e| e.name == "deep_dormant" && e.verdict == MemoryVerdict::Over)
    );

    // Breaching Warm Dormant maximum fails the gate.
    let mut bad_warm = passing.clone();
    bad_warm.warm_dormant_mb = 27.1;
    assert!(!bad_warm.evaluate().passed);

    // Breaching Compact Live Music maximum fails the gate.
    let mut bad_compact = passing.clone();
    bad_compact.compact_music_mb = 35.2;
    assert!(!bad_compact.evaluate().passed);

    // Breaching Expanded maximum fails the gate.
    let mut bad_expanded = passing.clone();
    bad_expanded.expanded_mb = 51.5;
    bad_expanded.expanded_settlement = settled_stage(51.5);
    assert!(!bad_expanded.evaluate().passed);

    // Idle CPU >= 0.05% fails the gate.
    let mut bad_cpu = passing.clone();
    bad_cpu.deep_idle_cpu_pct = 0.05;
    assert!(!bad_cpu.evaluate().passed);

    // The displayed Settings footprint must be settled and within the release.toml range.
    let mut measuring_display = passing.clone();
    measuring_display.settings_displayed_mb = None;
    let res = measuring_display.evaluate();
    assert!(!res.passed);
    assert!(res.checks.iter().any(|c| {
        !c.passed && c.name == "Settings Displayed Footprint" && c.measured == "measuring"
    }));

    // 28.1 MB is above the 28 MB floor but inside the 33 MB maximum: it passes and is reported.
    let mut above_display = passing.clone();
    above_display.settings_displayed_mb = Some(28.1);
    let res = above_display.evaluate();
    assert!(
        res.passed,
        "a displayed footprint above the floor but within the range must pass: {res:?}"
    );
    assert!(res.checks.iter().any(|c| {
        c.passed
            && c.name == "Settings Displayed Footprint"
            && c.measured == "28.10 MB"
            && c.ceiling == "28.0-33.0 MB"
    }));
    assert!(res.to_markdown_table().contains(
        "| Settings Displayed Footprint | 28.10 MB | 28.0-33.0 MB | PASS (above floor) |"
    ));

    let mut bad_display = passing.clone();
    bad_display.settings_displayed_mb = Some(33.1);
    let res = bad_display.evaluate();
    assert!(!res.passed);
    assert!(
        res.checks
            .iter()
            .any(|c| !c.passed && c.name == "Settings Displayed Footprint")
    );

    let mut good_display = passing.clone();
    good_display.settings_displayed_mb = Some(26.9);
    assert!(good_display.evaluate().passed);

    // A pending Settings telemetry wake or idle Settings CPU >= 0.05% fails the gate.
    let mut bad_settings_timer = passing.clone();
    bad_settings_timer.settings_idle_no_timer = false;
    assert!(!bad_settings_timer.evaluate().passed);

    let mut bad_settings_cpu = passing.clone();
    bad_settings_cpu.settings_idle_cpu_pct = 0.05;
    assert!(!bad_settings_cpu.evaluate().passed);

    // A Settings host retained after close (the old hide path) fails the gate even when every
    // footprint ceiling and timer check passes: the Runtime must be released.
    let mut retained_settings_host = passing.clone();
    retained_settings_host.settings_host_released = false;
    let res = retained_settings_host.evaluate();
    assert!(!res.passed);
    assert!(res.checks.iter().any(|c| {
        !c.passed && c.name == "Settings Host Released on Close" && c.measured == "retained"
    }));

    // Post-churn delta >= 2.0 MB fails the gate.
    let mut bad_churn = passing.clone();
    bad_churn.post_churn_delta_mb = 2.0;
    assert!(!bad_churn.evaluate().passed);

    // Any leaked FD (> 0) fails the gate.
    let mut bad_fd = passing.clone();
    bad_fd.fd_delta = 1;
    assert!(!bad_fd.evaluate().passed);

    // Oversized artwork (> 126 KiB) or shelf cache (> 576 KiB) fails the gate.
    let mut bad_art = passing.clone();
    bad_art.artwork_peak_bytes = 126 * 1024 + 4;
    assert!(!bad_art.evaluate().passed);

    let mut bad_thumbs = passing;
    bad_thumbs.shelf_thumbnails_peak_bytes = 576 * 1024 + 4;
    assert!(!bad_thumbs.evaluate().passed);
}

// REG-T176-1: see docs/regressions.md
#[test]
fn memory_ranges_report_above_the_floor_and_still_fail_over_the_maximum() {
    type Setter = fn(&mut ReleaseGateMetrics, f64);
    let cases: [(&str, MemoryRange, Setter); 8] = [
        (
            "deep_dormant",
            V1MemoryCeilings::DEEP_DORMANT_RANGE,
            |metrics, value| metrics.deep_dormant_mb = value,
        ),
        (
            "warmed_deep_dormant",
            V1MemoryCeilings::WARMED_DEEP_DORMANT_RANGE,
            |metrics, value| metrics.deep_dormant_warmed_mb = value,
        ),
        (
            "warm_dormant",
            V1MemoryCeilings::WARM_DORMANT_RANGE,
            |metrics, value| metrics.warm_dormant_mb = value,
        ),
        (
            "compact_music",
            V1MemoryCeilings::COMPACT_MUSIC_RANGE,
            |metrics, value| {
                metrics.compact_music_mb = value;
                metrics.compact_music_settlement = settled_stage(value);
            },
        ),
        (
            "expanded",
            V1MemoryCeilings::EXPANDED_RANGE,
            |metrics, value| {
                metrics.expanded_mb = value;
                metrics.expanded_settlement = settled_stage(value);
            },
        ),
        (
            "settings_open",
            V1MemoryCeilings::SETTINGS_OPEN_RANGE,
            |metrics, value| {
                metrics.settings_open_mb = value;
                metrics.settings_open_settlement = settled_stage(value);
            },
        ),
        (
            "settings_displayed",
            V1MemoryCeilings::SETTINGS_OPEN_RANGE,
            |metrics, value| metrics.settings_displayed_mb = Some(value),
        ),
        (
            "settings_open_warm",
            V1MemoryCeilings::SETTINGS_OPEN_RANGE,
            |metrics, value| {
                metrics.settings_open_warm_mb = value;
                metrics.settings_open_warm_settlement = settled_stage(value);
            },
        ),
    ];

    for (name, range, set) in cases {
        let mut within = passing_metrics();
        set(&mut within, range.floor_mb);
        let result = within.evaluate();
        assert!(result.passed, "{name} at its floor must pass: {result:?}");
        assert!(
            result.ranges.iter().any(|evidence| {
                evidence.name == name
                    && evidence.verdict == MemoryVerdict::Within
                    && evidence.measured_mb == range.floor_mb
            }),
            "{name} at its floor must be within, got {:?}",
            result.ranges
        );

        let mut above = passing_metrics();
        set(&mut above, range.floor_mb + 0.1);
        let result = above.evaluate();
        assert!(
            result.passed,
            "{name} above its floor but within the maximum must pass: {result:?}"
        );
        assert!(
            result.ranges.iter().any(|evidence| {
                evidence.name == name
                    && evidence.verdict == MemoryVerdict::AboveFloor
                    && evidence.measured_mb == range.floor_mb + 0.1
            }),
            "{name} above its floor must report above_floor, got {:?}",
            result.ranges
        );
        assert!(
            result
                .range_lines()
                .iter()
                .any(|line| line.contains(&format!("name={name} "))
                    && line.contains("verdict=above_floor")),
            "{name} must emit a GATE_RANGE line"
        );
        assert!(
            result
                .above_floor_rows()
                .iter()
                .any(|evidence| evidence.name == name),
            "{name} must appear in the above-floor block"
        );

        let mut over = passing_metrics();
        set(&mut over, range.max_mb + 0.1);
        let result = over.evaluate();
        assert!(
            !result.passed,
            "{name} above its maximum must still fail the gate: {result:?}"
        );
        assert!(
            result.ranges.iter().any(|evidence| {
                evidence.name == name
                    && evidence.verdict == MemoryVerdict::Over
                    && !evidence.verdict.passed()
            }),
            "{name} above its maximum must classify over, got {:?}",
            result.ranges
        );
        assert!(
            result.checks.iter().any(|check| check.ceiling
                == format!("{:.1}-{:.1} MB", range.floor_mb, range.max_mb)
                && !check.passed),
            "{name} must keep the failing gate row"
        );
    }
}

#[test]
fn static_procwatch_gauges_track_artwork_and_shelf_thumbnails_accurately() {
    set_artwork_rgba_bytes(123_904);
    set_shelf_thumbnail_bytes(294_912);

    assert_eq!(artwork_rgba_bytes(), 123_904);
    assert_eq!(shelf_thumbnail_bytes(), 294_912);

    let gauges = procwatch::gauges();
    assert!(
        gauges
            .iter()
            .any(|&(name, val)| name == GAUGE_ARTWORK_RGBA && val == 123_904),
        "expected {GAUGE_ARTWORK_RGBA} gauge in {gauges:?}"
    );
    assert!(
        gauges
            .iter()
            .any(|&(name, val)| name == GAUGE_SHELF_THUMBNAILS && val == 294_912),
        "expected {GAUGE_SHELF_THUMBNAILS} gauge in {gauges:?}"
    );

    set_artwork_rgba_bytes(0);
    set_shelf_thumbnail_bytes(0);
    assert_eq!(artwork_rgba_bytes(), 0);
    assert_eq!(shelf_thumbnail_bytes(), 0);
}

#[test]
fn current_footprint_and_lifetime_peak_labels_are_distinct_and_unambiguous() {
    assert_ne!(CURRENT_FOOTPRINT_LABEL, LIFETIME_PEAK_LABEL);
    assert_eq!(CURRENT_FOOTPRINT_LABEL, "CURRENT FOOTPRINT");
    assert_eq!(LIFETIME_PEAK_LABEL, "Lifetime peak");
    assert_ne!(CURRENT_FOOTPRINT_LABEL.to_ascii_lowercase(), "peak");

    let settled = MemoryTelemetry {
        footprint_bytes: 42_860_000,
        footprint_peak_bytes: 200_000_000,
        phase: NotchPhase::WarmDormant,
        ..MemoryTelemetry::default()
    };
    assert_eq!(format_mb(settled.footprint_bytes), "40.9 MB");
    assert_eq!(format_mb(settled.footprint_peak_bytes), "190.7 MB");
    assert_ne!(
        format_mb(settled.footprint_bytes),
        format_mb(settled.footprint_peak_bytes)
    );
}

#[test]
fn telemetry_formatting_produces_clean_tabular_readouts() {
    assert_eq!(format_mb(15 * MIB), "15.0 MB");
    assert_eq!(format_mb(0), "0.0 MB");
    assert_eq!(format_compact_bytes(0), "0 B");
    assert_eq!(format_compact_bytes(512), "512 B");
    assert_eq!(format_compact_bytes(123_904), "121 KB");
    assert_eq!(format_compact_bytes(2 * MIB + 512 * 1024), "2.5 MB");
}

#[test]
fn settled_gate_stage_measures_the_late_plateau_and_reports_transient_release() {
    // #38 diagnostic: Settings first paint reads 88.56 MB at 6 s while the owned graphics
    // pool is resident, then sits flat at 27.2 MB from 14 s onwards.
    let settings = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 0,
            footprint_mb: 88.56,
            presents: 0,
        }),
        &[
            SettleSample {
                elapsed_ms: 14_010,
                footprint_mb: 27.2,
                presents: 0,
            },
            SettleSample {
                elapsed_ms: 16_020,
                footprint_mb: 27.2,
                presents: 0,
            },
        ],
    );

    assert!(settings.settled);
    assert_eq!(settings.elapsed_ms, 16_020);
    assert!((settings.measured_mb - 27.2).abs() < 1e-9);
    assert!(settings.spread_mb == Some(0.0));
    assert!((settings.transient_release_mb() - 61.36).abs() < 1e-9);
    assert!(
        settings.is_transient_only_over(V1MemoryCeilings::SETTINGS_OPEN_MB),
        "an early 88 MB spike that settles at 27 MB is a transient, not a 28 MB breach"
    );
    assert!(
        !settings.is_transient_only_over(V1MemoryCeilings::WARM_DORMANT_MB),
        "27.2 MB exceeds the 22 MB warm ceiling even at the settled plateau"
    );
}

#[test]
fn settled_gate_stage_rejects_early_short_and_moving_readings() {
    // A flat 6/8 s plateau is still the first-paint graphics pool, not the settled contract.
    let early = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 0,
            footprint_mb: 40.11,
            presents: 0,
        }),
        &[
            SettleSample {
                elapsed_ms: 6_000,
                footprint_mb: 40.10,
                presents: 0,
            },
            SettleSample {
                elapsed_ms: 8_000,
                footprint_mb: 40.05,
                presents: 0,
            },
        ],
    );
    assert!(!early.settled);

    // Two readings 200 ms apart are one reading, not a stability check.
    let hasty = StageSettlement::from_samples(
        None,
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb: 38.27,
                presents: 0,
            },
            SettleSample {
                elapsed_ms: 14_200,
                footprint_mb: 38.27,
                presents: 0,
            },
        ],
    );
    assert!(!hasty.settled);

    // The pool is still releasing: 43.49 -> 39.00 moves more than the 1 MB tolerance.
    let moving = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 0,
            footprint_mb: 88.56,
            presents: 0,
        }),
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb: 26.0,
                presents: 0,
            },
            SettleSample {
                elapsed_ms: 16_000,
                footprint_mb: 27.9,
                presents: 0,
            },
        ],
    );
    assert!(!moving.settled);
    assert!(
        moving
            .spread_mb
            .is_some_and(|spread| spread > GATE_SETTLE_TOLERANCE_MB)
    );

    // No late reading at all.
    let missing = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 0,
            footprint_mb: 40.0,
            presents: 0,
        }),
        &[],
    );
    assert!(!missing.settled);
    assert_eq!(missing.measured_mb, 0.0);
    assert_eq!(missing.spread_mb, None);
    assert_eq!(missing.transient_release_mb(), 0.0);
}

// REG-T152-1: see docs/regressions.md
#[test]
fn a_settled_stage_requires_no_notch_frame_between_early_and_late_readings() {
    let early = SettleSample {
        elapsed_ms: 9_400,
        footprint_mb: 35.0,
        presents: 120,
    };

    // A numerically flat plateau with no drawn frame is settled.
    let quiet = StageSettlement::from_samples(
        Some(early),
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb: 34.0,
                presents: 120,
            },
            SettleSample {
                elapsed_ms: 16_000,
                footprint_mb: 34.0,
                presents: 120,
            },
        ],
    );
    assert!(quiet.settled);
    assert_eq!(quiet.presented_frames, 0);

    // One frame drawn after the early reading (the gate's own read-only probe did this) makes
    // the plateau a measurement-window artefact even when both late readings agree exactly.
    let disturbed = StageSettlement::from_samples(
        Some(early),
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb: 34.0,
                presents: 121,
            },
            SettleSample {
                elapsed_ms: 16_000,
                footprint_mb: 34.0,
                presents: 121,
            },
        ],
    );
    assert_eq!(disturbed.presented_frames, 1);
    assert!(
        !disturbed.settled,
        "a frame presented between the early and late readings invalidates the plateau"
    );
    assert_eq!(disturbed.measured_mb, 34.0, "the reading is still reported");
    assert_eq!(disturbed.spread_mb, Some(0.0));

    // A present that happened before the early reading belongs to the stage transition, not to
    // the measured window.
    let prior = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 6_000,
            footprint_mb: 35.0,
            presents: 121,
        }),
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb: 34.0,
                presents: 121,
            },
            SettleSample {
                elapsed_ms: 16_000,
                footprint_mb: 34.0,
                presents: 121,
            },
        ],
    );
    assert_eq!(prior.presented_frames, 0);
    assert!(prior.settled);
}

// REG-T152-1: see docs/regressions.md
#[test]
fn a_presented_frame_fails_every_settled_stage_row_in_both_gate_modes() {
    let disturbed = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 9_400,
            footprint_mb: 34.0,
            presents: 5,
        }),
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb: 34.0,
                presents: 6,
            },
            SettleSample {
                elapsed_ms: 16_000,
                footprint_mb: 34.0,
                presents: 6,
            },
        ],
    );
    assert_eq!(disturbed.presented_frames, 1);

    let mut metrics = ReleaseGateMetrics {
        compact_music_mb: 34.0,
        compact_music_settlement: disturbed.clone(),
        expanded_mb: 34.0,
        expanded_settlement: disturbed.clone(),
        settings_open_mb: 27.0,
        settings_open_settlement: disturbed.clone(),
        settings_displayed_mb: Some(27.0),
        settings_open_warm_mb: 27.0,
        settings_open_warm_settlement: disturbed.clone(),
        settings_idle_no_timer: true,
        settings_host_released: true,
        ..ReleaseGateMetrics::default()
    };
    let result = metrics.evaluate();
    for name in [
        "Compact Settled Sample Frames",
        "Expanded Settled Sample Frames",
        "Settings Settled Sample Frames",
        "Settings Warm Settled Sample Frames",
    ] {
        let check = result
            .checks
            .iter()
            .find(|check| check.name == name)
            .unwrap_or_else(|| panic!("missing gate row {name}"));
        assert!(!check.passed, "{name} must fail when a frame was presented");
        assert!(
            check.measured.contains('1'),
            "{name} must name the presented frame count: {check:?}"
        );
    }
    assert!(
        !result.passed_for(GateMode::Functional),
        "the present count is a functional invariant, not busy-host memory evidence"
    );
    assert!(!result.passed_for(GateMode::Final));

    // With no frame in any window the same evidence passes every row and both modes.
    metrics.compact_music_mb = 24.0;
    metrics.compact_music_settlement = settled_stage(24.0);
    metrics.expanded_settlement = settled_stage(34.0);
    metrics.settings_open_settlement = settled_stage(27.0);
    metrics.settings_open_warm_settlement = settled_stage(27.0);
    let result = metrics.evaluate();
    for name in [
        "Compact Settled Sample Frames",
        "Expanded Settled Sample Frames",
        "Settings Settled Sample Frames",
        "Settings Warm Settled Sample Frames",
    ] {
        let check = result
            .checks
            .iter()
            .find(|check| check.name == name)
            .unwrap_or_else(|| panic!("missing gate row {name}"));
        assert!(
            check.passed,
            "{name} must pass with zero presents: {check:?}"
        );
    }
    assert!(result.passed_for(GateMode::Functional));
    assert!(result.passed_for(GateMode::Final));
}

// REG-092, REG-T176-1: see docs/regressions.md
#[test]
fn release_gate_distinguishes_a_transient_settings_spike_from_a_stable_overage() {
    let passing = ReleaseGateMetrics {
        deep_dormant_mb: 14.8,
        deep_dormant_warmed_mb: 24.0,
        warm_dormant_mb: 18.2,
        compact_music_mb: 24.5,
        compact_music_settlement: settled_stage(24.5),
        expanded_mb: 33.4,
        expanded_settlement: settled_stage(33.4),
        settings_open_mb: 27.5,
        settings_open_settlement: StageSettlement::from_samples(
            Some(SettleSample {
                elapsed_ms: 0,
                footprint_mb: 78.66,
                presents: 0,
            }),
            &[
                SettleSample {
                    elapsed_ms: 14_000,
                    footprint_mb: 27.5,
                    presents: 0,
                },
                SettleSample {
                    elapsed_ms: 16_000,
                    footprint_mb: 27.5,
                    presents: 0,
                },
            ],
        ),
        settings_displayed_mb: Some(26.9),
        settings_open_warm_mb: 27.8,
        settings_open_warm_settlement: StageSettlement::from_samples(
            Some(SettleSample {
                elapsed_ms: 0,
                footprint_mb: 98.56,
                presents: 0,
            }),
            &[
                SettleSample {
                    elapsed_ms: 14_000,
                    footprint_mb: 27.8,
                    presents: 0,
                },
                SettleSample {
                    elapsed_ms: 16_000,
                    footprint_mb: 27.8,
                    presents: 0,
                },
            ],
        ),
        settings_idle_no_timer: true,
        settings_host_released: true,
        settings_idle_cpu_pct: 0.00,
        deep_idle_cpu_pct: 0.01,
        warm_idle_cpu_pct: 0.02,
        post_churn_delta_mb: 0.45,
        fd_delta: 0,
        settings_closed_delta_mb: Some(0.20),
        artwork_peak_bytes: 123_904,
        shelf_thumbnails_peak_bytes: 294_912,
    };

    // The 6 s graphics pool passes over the release.toml ceiling but the settled sample does not: the gate
    // passes and the evidence classifies the excursion as transient-only.
    let result = passing.evaluate();
    assert!(
        result.passed,
        "expected settled samples to pass: {result:?}"
    );
    assert!(
        result
            .checks
            .iter()
            .any(|c| c.name == "Settings Settled Sample" && c.passed)
    );

    // A stable 28.5 MB Settings window is above the 28 MB floor but inside the 33 MB maximum:
    // it passes and the range evidence names it above the floor.
    let mut above = passing.clone();
    above.settings_open_mb = 28.5;
    above.settings_open_settlement = settled_stage(28.5);
    let result = above.evaluate();
    assert!(
        result.passed,
        "28.5 MB is above the floor but within the range: {result:?}"
    );
    assert!(result.ranges.iter().any(|e| e.name == "settings_open"
        && e.verdict == MemoryVerdict::AboveFloor
        && e.measured_mb == 28.5));
    assert!(result.to_markdown_table().contains("PASS (above floor)"));

    // A genuinely stable 33.5 MB Settings window fails the release.toml maximum.
    let mut stable = passing.clone();
    stable.settings_open_mb = 33.5;
    stable.settings_open_settlement = settled_stage(33.5);
    let result = stable.evaluate();
    assert!(!result.passed);
    assert!(
        result
            .checks
            .iter()
            .any(|c| !c.passed && c.name == "Settings Open Footprint")
    );
    assert!(
        !stable
            .settings_open_settlement
            .is_transient_only_over(V1MemoryCeilings::SETTINGS_OPEN_MB)
    );

    // A late sample that is still moving fails the settled-sample contract, not the ceiling,
    // so the failure is visibly a measurement race rather than a retention regression.
    let mut moving = passing.clone();
    moving.settings_open_mb = 27.9;
    moving.settings_open_settlement = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 0,
            footprint_mb: 88.56,
            presents: 0,
        }),
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb: 26.0,
                presents: 0,
            },
            SettleSample {
                elapsed_ms: 16_000,
                footprint_mb: 27.9,
                presents: 0,
            },
        ],
    );
    let result = moving.evaluate();
    assert!(!result.passed);
    assert!(
        result
            .checks
            .iter()
            .any(|c| !c.passed && c.name == "Settings Settled Sample")
    );

    // Compact and the warm Settings open carry the same contract.
    let mut bad_compact = passing.clone();
    bad_compact.compact_music_settlement = StageSettlement::default();
    assert!(!bad_compact.evaluate().passed);
    let mut bad_warm = passing;
    bad_warm.settings_open_warm_settlement = settled_stage(33.5);
    bad_warm.settings_open_warm_mb = 33.5;
    let result = bad_warm.evaluate();
    assert!(!result.passed);
    assert!(
        result
            .checks
            .iter()
            .any(|c| !c.passed && c.name == "Settings Open (warm) Footprint")
    );
}

// REG-094: see docs/regressions.md
#[test]
fn expanded_stage_uses_the_late_plateau_and_keeps_the_46_mb_floor() {
    // Fresh host evidence: the 9.4 s expanded sample reads 56.17 MB while the first-surface
    // graphics pool is resident, then settles at 41.48 MB from 14 s.
    let early_mb = 56.17;
    let expanded = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 0,
            footprint_mb: early_mb,
            presents: 0,
        }),
        &[
            SettleSample {
                elapsed_ms: 14_010,
                footprint_mb: 41.48,
                presents: 0,
            },
            SettleSample {
                elapsed_ms: 16_020,
                footprint_mb: 41.48,
                presents: 0,
            },
        ],
    );
    assert!(expanded.settled);
    assert!(
        expanded.is_transient_only_over(V1MemoryCeilings::EXPANDED_MB),
        "an early 56 MB expanded spike that settles at 41 MB is a transient, not a range breach"
    );
    assert!((expanded.transient_release_mb() - 14.69).abs() < 1e-9);

    let metrics = ReleaseGateMetrics {
        expanded_mb: expanded.measured_mb,
        expanded_settlement: expanded.clone(),
        ..ReleaseGateMetrics::default()
    };
    let check = metrics
        .evaluate()
        .checks
        .into_iter()
        .find(|c| c.name == "Expanded Settled Sample")
        .expect("expanded settlement check");
    assert!(check.passed, "expected settled expanded to pass: {check:?}");

    // A late expanded reading that is still moving fails the settled contract, not the ceiling.
    let moving = StageSettlement::from_samples(
        Some(SettleSample {
            elapsed_ms: 0,
            footprint_mb: early_mb,
            presents: 0,
        }),
        &[
            SettleSample {
                elapsed_ms: 14_000,
                footprint_mb: 56.17,
                presents: 0,
            },
            SettleSample {
                elapsed_ms: 16_000,
                footprint_mb: 50.00,
                presents: 0,
            },
        ],
    );
    assert!(!moving.settled);
    let metrics = ReleaseGateMetrics {
        expanded_mb: moving.measured_mb,
        expanded_settlement: moving,
        ..ReleaseGateMetrics::default()
    };
    let check = metrics
        .evaluate()
        .checks
        .into_iter()
        .find(|c| c.name == "Expanded Settled Sample")
        .expect("expanded settlement check");
    assert!(!check.passed);

    // A stable 47.2 MB expanded plateau is above the 46 MB floor but inside the 51 MB maximum:
    // it passes with the above-floor note, while the settled sample itself is stable.
    let metrics = ReleaseGateMetrics {
        expanded_mb: 47.2,
        expanded_settlement: settled_stage(47.2),
        ..ReleaseGateMetrics::default()
    };
    let result = metrics.evaluate();
    assert!(
        result
            .checks
            .iter()
            .any(|c| c.passed && c.name == "Expanded Notch Footprint")
    );
    assert!(
        result
            .checks
            .iter()
            .any(|c| c.passed && c.name == "Expanded Settled Sample")
    );
    assert!(result.to_markdown_table().contains("PASS (above floor)"));

    // A stable 51.2 MB expanded plateau is a real maximum breach, while the settled sample
    // itself is stable (so the two failure modes stay distinguishable).
    let metrics = ReleaseGateMetrics {
        expanded_mb: 51.2,
        expanded_settlement: settled_stage(51.2),
        ..ReleaseGateMetrics::default()
    };
    let result = metrics.evaluate();
    assert!(
        result
            .checks
            .iter()
            .any(|c| !c.passed && c.name == "Expanded Notch Footprint")
    );
    assert!(
        result
            .checks
            .iter()
            .any(|c| c.passed && c.name == "Expanded Settled Sample")
    );
}

// REG-094: see docs/regressions.md
#[test]
fn stage_peak_tracks_peak_time_transient_area_and_time_above_settled() {
    let samples = [
        PeakSample {
            elapsed_ms: 0,
            footprint_mb: 18.0,
        },
        PeakSample {
            elapsed_ms: 100,
            footprint_mb: 40.0,
        },
        PeakSample {
            elapsed_ms: 200,
            footprint_mb: 80.0,
        },
        PeakSample {
            elapsed_ms: 300,
            footprint_mb: 50.0,
        },
        PeakSample {
            elapsed_ms: 400,
            footprint_mb: 20.0,
        },
    ];
    let peak = StagePeak::from_samples(&samples, 20.0);
    assert_eq!(peak.peak_mb, 80.0);
    assert_eq!(peak.t_peak_ms, 200);
    assert_eq!(peak.settled_mb, 20.0);
    assert_eq!(peak.transient_mb, 60.0);
    assert_eq!(peak.baseline_mb, 18.0);
    assert_eq!(peak.samples, 5);
    // 40, 80 and 50 MB are all above settled + 10 MB: 3 × 100 ms.
    assert_eq!(peak.above_settled_ms, 300);
    // 20 + 60 + 30 MB for 100 ms each.
    assert!((peak.area_mb_s - 11.0).abs() < 1e-9, "{peak:?}");

    let line = peak.gate_line("compact_music");
    assert!(line.starts_with("GATE_PEAK stage=compact_music "));
    assert!(line.contains("peak_mb=80.00"));
    assert!(line.contains("t_peak_ms=200"));
    assert!(line.contains("settled_mb=20.00"));
    assert!(line.contains("transient_mb=60.00"));
    assert!(line.contains("advisory=true"));
    let parsed = parse_gate_peak_line(&line).expect("round-trip GATE_PEAK");
    assert_eq!(parsed.stage, "compact_music");
    assert_eq!(parsed.peak_mb, 80.0);
    assert_eq!(parsed.t_peak_ms, 200);
    assert_eq!(parsed.settled_mb, 20.0);
    assert_eq!(parsed.transient_mb, 60.0);
}

#[test]
fn stage_peak_handles_no_samples_ties_and_a_settled_above_the_peak() {
    let empty = StagePeak::from_samples(&[], 19.5);
    assert_eq!(empty.settled_mb, 19.5);
    assert_eq!(empty.peak_mb, 0.0);
    assert_eq!(empty.samples, 0);

    // Equal peaks keep the earliest crossing.
    let tie = StagePeak::from_samples(
        &[
            PeakSample {
                elapsed_ms: 40,
                footprint_mb: 60.0,
            },
            PeakSample {
                elapsed_ms: 80,
                footprint_mb: 60.0,
            },
        ],
        30.0,
    );
    assert_eq!(tie.t_peak_ms, 40);
    assert_eq!(tie.transient_mb, 30.0);

    // A settled plateau above the sampled peak is no transient, never a negative one.
    let quiet = StagePeak::from_samples(
        &[PeakSample {
            elapsed_ms: 10,
            footprint_mb: 21.0,
        }],
        25.0,
    );
    assert_eq!(quiet.transient_mb, 0.0);
    assert_eq!(quiet.above_settled_ms, 0);
    assert_eq!(quiet.area_mb_s, 0.0);
}

#[test]
fn gate_marker_parsers_accept_the_script_lines_and_reject_other_output() {
    let peak = parse_gate_peak_line(
        "GATE_PEAK stage=settings_open peak_mb=112.40 t_peak_ms=225 settled_mb=48.10 transient_mb=64.30 above_settled_10_mb_ms=1820 area_mb_s=41.20 baseline_mb=17.30 samples=410 advisory=true",
    )
    .expect("peak marker");
    assert_eq!(peak.stage, "settings_open");
    assert_eq!(peak.peak_mb, 112.4);
    assert_eq!(peak.t_peak_ms, 225);
    assert_eq!(peak.settled_mb, 48.1);
    assert_eq!(peak.transient_mb, 64.3);

    assert!(parse_gate_peak_line("GATE_STAGE stage=settings_open footprint_mb=48.10").is_none());
    assert!(parse_gate_peak_line("GATE_PEAK stage=bad peak_mb=n/a").is_none());

    let startup = parse_gate_startup_peak_line(
        "GATE_STARTUP_PEAK peak_mb=80.60 t_peak_ms=640 settled_mb=21.00 transient_mb=59.60 window_ms=6200 samples=155 advisory=true",
    )
    .expect("startup peak");
    assert_eq!(startup.peak_mb, 80.6);
    assert_eq!(startup.t_peak_ms, 640);
    assert_eq!(startup.settled_mb, 21.0);
    assert!(
        parse_gate_startup_peak_line(
            "GATE_PEAK stage=compact peak_mb=80 t_peak_ms=1 settled_mb=20 transient_mb=60"
        )
        .is_none()
    );

    let churn = parse_gate_fast_churn_line(
        "GATE_CHURN_FAST_SUMMARY cycles=10 seconds=8.412 within_10s=true footprint_mb=31.20",
    )
    .expect("fast churn summary");
    assert_eq!(churn.cycles, 10);
    assert!((churn.seconds - 8.412).abs() < 1e-9);
    assert!(churn.within_10s);
    assert!(
        parse_gate_fast_churn_line("GATE_CHURN_FAST_SUMMARY seconds=10.5 within_10s=false")
            .is_none()
    );
}
