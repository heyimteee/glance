//! Release-gate mode rules (#48).
//!
//! A functional gate runs every stage on a busy host and reports memory evidence, but only a
//! `--final` run on a quiet host may certify the absolute deep/post ceilings. The distinction
//! must be explicit in the pure result, not just in the shell wrapper.

use glance_core::telemetry::{
    GateMode, ReleaseGateMetrics, SettleSample, StageSettlement, V1MemoryCeilings,
};

fn settled(footprint_mb: f64) -> StageSettlement {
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

fn metrics(deep_mb: f64, warmed_deep_mb: f64) -> ReleaseGateMetrics {
    ReleaseGateMetrics {
        deep_dormant_mb: deep_mb,
        deep_dormant_warmed_mb: warmed_deep_mb,
        warm_dormant_mb: 18.0,
        compact_music_mb: 24.0,
        compact_music_settlement: settled(24.0),
        expanded_mb: 34.0,
        expanded_settlement: settled(34.0),
        settings_open_mb: 27.5,
        settings_open_settlement: settled(27.5),
        settings_displayed_mb: Some(26.9),
        settings_open_warm_mb: 27.8,
        settings_open_warm_settlement: settled(27.8),
        settings_idle_no_timer: true,
        settings_host_released: true,
        settings_idle_cpu_pct: 0.01,
        deep_idle_cpu_pct: 0.01,
        warm_idle_cpu_pct: 0.01,
        post_churn_delta_mb: 0.4,
        fd_delta: 0,
        settings_closed_delta_mb: Some(0.2),
        artwork_peak_bytes: 0,
        shelf_thumbnails_peak_bytes: 0,
    }
}

#[test]
fn final_mode_certifies_all_memory_ceilings() {
    assert_eq!(GateMode::from_env_value(Some("final")), GateMode::Final);
    assert_eq!(GateMode::from_env_value(None), GateMode::Final);
    assert!(GateMode::Final.certifies_memory());
    assert_eq!(GateMode::Final.label(), "final");

    let over = metrics(
        V1MemoryCeilings::DEEP_DORMANT_MB + 3.0,
        V1MemoryCeilings::WARMED_DEEP_DORMANT_MB + 3.0,
    );
    let result = over.evaluate();
    assert!(!result.passed);
    assert!(!result.passed_for(GateMode::Final));
    assert!(
        !result
            .to_markdown_table_for(GateMode::Final)
            .contains("INFO"),
        "final mode shows real PASS/FAIL statuses"
    );
}

#[test]
fn functional_mode_reports_all_memory_evidence_without_certifying_it() {
    assert_eq!(
        GateMode::from_env_value(Some("functional")),
        GateMode::Functional
    );
    assert_eq!(
        GateMode::from_env_value(Some("FUNCTIONAL")),
        GateMode::Functional
    );
    assert!(!GateMode::Functional.certifies_memory());
    assert_eq!(GateMode::Functional.label(), "functional");

    let mut over = metrics(
        V1MemoryCeilings::DEEP_DORMANT_MB + 3.0,
        V1MemoryCeilings::WARMED_DEEP_DORMANT_MB + 3.0,
    );
    over.compact_music_mb = V1MemoryCeilings::COMPACT_MUSIC_MB + 7.8;
    over.compact_music_settlement = settled(over.compact_music_mb);
    over.settings_open_mb = V1MemoryCeilings::SETTINGS_OPEN_MB + 43.0;
    over.settings_open_settlement = settled(over.settings_open_mb);
    over.post_churn_delta_mb = V1MemoryCeilings::CHURN_DELTA_MB + 1.0;
    let result = over.evaluate();
    assert!(
        result.passed_for(GateMode::Functional),
        "a busy host may exceed any memory ceiling in a functional run"
    );
    assert!(
        !result.passed_for(GateMode::Final),
        "the same evidence must not be certified as a release acceptance"
    );
    assert!(!result.certified(GateMode::Functional));
    assert!(!result.certified(GateMode::Final));
    let table = result.to_markdown_table_for(GateMode::Functional);
    assert_eq!(
        table.matches("INFO").count(),
        5,
        "all over-ceiling memory evidence is informational:\n{table}"
    );
}

#[test]
fn functional_mode_still_fails_non_memory_invariants() {
    let mut bad_timer = metrics(14.0, 24.0);
    bad_timer.settings_idle_no_timer = false;
    assert!(
        !bad_timer.evaluate().passed_for(GateMode::Functional),
        "the no-timer invariant is not memory evidence"
    );

    let mut bad_host = metrics(14.0, 24.0);
    bad_host.settings_host_released = false;
    assert!(
        !bad_host.evaluate().passed_for(GateMode::Functional),
        "the Settings Host/Runtime release invariant is not memory evidence"
    );

    let mut bad_fd = metrics(14.0, 24.0);
    bad_fd.fd_delta = 1;
    assert!(
        !bad_fd.evaluate().passed_for(GateMode::Functional),
        "an FD leak is a functional regression, not a noisy memory reading"
    );

    let mut over_compact = metrics(14.0, 24.0);
    over_compact.compact_music_mb = V1MemoryCeilings::COMPACT_MUSIC_MB + 5.0;
    over_compact.compact_music_settlement = settled(over_compact.compact_music_mb);
    assert!(
        over_compact.evaluate().passed_for(GateMode::Functional),
        "a compact memory overage is functional evidence, not a functional failure"
    );
    assert!(
        !over_compact.evaluate().passed_for(GateMode::Final),
        "final mode still certifies the compact ceiling"
    );
}

#[test]
fn a_clean_run_is_certified_in_final_mode_only() {
    let clean = metrics(14.0, 24.0);
    let result = clean.evaluate();
    assert!(result.passed_for(GateMode::Functional));
    assert!(result.passed_for(GateMode::Final));
    assert!(!result.certified(GateMode::Functional));
    assert!(result.certified(GateMode::Final));
}
