use glance_core::machine::NotchPhase;
use glance_core::telemetry::{
    BudgetHealth, CURRENT_FOOTPRINT_LABEL, GAUGE_ARTWORK_RGBA, GAUGE_SHELF_THUMBNAILS,
    LIFETIME_PEAK_LABEL, MemoryTelemetry, ReleaseGateMetrics, V1MemoryCeilings, artwork_rgba_bytes,
    format_compact_bytes, format_mb, set_artwork_rgba_bytes, set_shelf_thumbnail_bytes,
    shelf_thumbnail_bytes,
};

const MIB: u64 = 1024 * 1024;

#[test]
fn v1_memory_ceilings_match_spec_and_classify_budget_health() {
    assert_eq!(V1MemoryCeilings::DEEP_DORMANT_MB, 18.0);
    assert_eq!(V1MemoryCeilings::WARM_DORMANT_MB, 22.0);
    assert_eq!(V1MemoryCeilings::COMPACT_MUSIC_MB, 30.0);
    assert_eq!(V1MemoryCeilings::EXPANDED_MB, 46.0);
    assert_eq!(V1MemoryCeilings::WARMED_DEEP_DORMANT_MB, 30.0);
    assert_eq!(V1MemoryCeilings::IDLE_CPU_PCT, 0.05);
    assert_eq!(V1MemoryCeilings::CHURN_DELTA_MB, 2.0);
    assert_eq!(V1MemoryCeilings::FD_LEAK_MAX, 0);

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

#[test]
fn settings_open_budget_rates_a_deep_dormant_settings_footprint_healthy() {
    let settings = MemoryTelemetry {
        footprint_bytes: 43 * MIB,
        phase: NotchPhase::DeepDormant,
        ..MemoryTelemetry::default()
    };

    // The notch-phase ceiling sees the visible Settings window as over budget.
    assert_eq!(settings.budget_health(), BudgetHealth::OverBudget);

    // Settings' own Memory tab rates the same footprint against the 55 MB Settings-open budget.
    let settings_ceiling = V1MemoryCeilings::SETTINGS_OPEN_MB;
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

#[test]
fn release_gate_metrics_evaluate_passes_within_all_v1_ceilings_and_fails_any_breach() {
    let passing = ReleaseGateMetrics {
        deep_dormant_mb: 14.8,
        deep_dormant_warmed_mb: 24.0,
        warm_dormant_mb: 18.2,
        compact_music_mb: 24.5,
        expanded_mb: 33.4,
        settings_open_mb: 42.0,
        settings_displayed_mb: Some(41.5),
        settings_open_warm_mb: 42.0,
        settings_idle_no_timer: true,
        settings_idle_cpu_pct: 0.00,
        deep_idle_cpu_pct: 0.01,
        warm_idle_cpu_pct: 0.02,
        post_churn_delta_mb: 0.45,
        fd_delta: 0,
        settings_closed_delta_mb: Some(0.20),
        artwork_peak_bytes: 123_904,
        shelf_thumbnails_peak_bytes: 294_912,
    };

    let result = passing.evaluate();
    assert!(result.passed, "expected all checks to pass: {result:?}");
    assert!(result.checks.iter().all(|c| c.passed));
    let md = result.to_markdown_table();
    assert!(md.contains("Deep Dormant"));
    assert!(md.contains("PASS"));
    assert!(!md.contains("FAIL"));

    // Breaching Deep Dormant ceiling fails the gate.
    let mut bad_deep = passing.clone();
    bad_deep.deep_dormant_mb = 18.1;
    let res = bad_deep.evaluate();
    assert!(!res.passed);
    assert!(
        res.checks
            .iter()
            .any(|c| !c.passed && c.name.contains("Deep Dormant"))
    );

    // Breaching Warm Dormant ceiling fails the gate.
    let mut bad_warm = passing.clone();
    bad_warm.warm_dormant_mb = 22.1;
    assert!(!bad_warm.evaluate().passed);

    // Breaching Compact Live Music ceiling fails the gate.
    let mut bad_compact = passing.clone();
    bad_compact.compact_music_mb = 30.2;
    assert!(!bad_compact.evaluate().passed);

    // Breaching Expanded ceiling fails the gate.
    let mut bad_expanded = passing.clone();
    bad_expanded.expanded_mb = 46.5;
    assert!(!bad_expanded.evaluate().passed);

    // Idle CPU >= 0.05% fails the gate.
    let mut bad_cpu = passing.clone();
    bad_cpu.deep_idle_cpu_pct = 0.05;
    assert!(!bad_cpu.evaluate().passed);

    // The displayed Settings footprint must be settled and <= 55 MB.
    let mut measuring_display = passing.clone();
    measuring_display.settings_displayed_mb = None;
    let res = measuring_display.evaluate();
    assert!(!res.passed);
    assert!(res.checks.iter().any(|c| {
        !c.passed && c.name == "Settings Displayed Footprint" && c.measured == "measuring"
    }));

    let mut bad_display = passing.clone();
    bad_display.settings_displayed_mb = Some(55.1);
    let res = bad_display.evaluate();
    assert!(!res.passed);
    assert!(
        res.checks
            .iter()
            .any(|c| !c.passed && c.name == "Settings Displayed Footprint")
    );

    let mut good_display = passing.clone();
    good_display.settings_displayed_mb = Some(42.9);
    assert!(good_display.evaluate().passed);

    // A pending Settings telemetry wake or idle Settings CPU >= 0.05% fails the gate.
    let mut bad_settings_timer = passing.clone();
    bad_settings_timer.settings_idle_no_timer = false;
    assert!(!bad_settings_timer.evaluate().passed);

    let mut bad_settings_cpu = passing.clone();
    bad_settings_cpu.settings_idle_cpu_pct = 0.05;
    assert!(!bad_settings_cpu.evaluate().passed);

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
