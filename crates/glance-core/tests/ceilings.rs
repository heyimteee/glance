//! One authoritative ceilings file (ADR 0006).
//!
//! `release.toml` is the file the user approves; the product and the gate scripts read the
//! same values. Changing a limit requires a dated ADR amendment and a diff to that file. The
//! assertions below are deliberately literal: they are the written approval, not a
//! recomputation of whatever the file happens to say.

use glance_core::ceilings::{self, COMMITTED, Ceilings};

/// 28 MB is the standing limit. 29 MB is the user's exception for v1.3.5 alone (#176); bumping the
/// version without restoring 28.0 in release.toml fails these tests.
fn approved_open_mb() -> f64 {
    if env!("CARGO_PKG_VERSION") == "1.3.5" {
        29.0
    } else {
        28.0
    }
}

fn fixture(open_mb: &str, first_switch_ms: &str) -> String {
    format!(
        r#"
schema = 1

[settings.memory]
open_mb = {open_mb}
closed_mb = 24.4
graphics_mb = 0.0

[settings.latency]
first_switch_ms = {first_switch_ms}
first_switch_drops = 1
first_switch_commit_ms = 10
standard_switch_ms = 9
standard_switch_commit_ms = 9
standard_switch_drops = 0
preview_ms = 18
preview_drops = 3

[notch.memory]
deep_dormant_mb = 18.0
warm_dormant_mb = 22.0
compact_mb = 30.0
expanded_mb = 46.0
warmed_deep_dormant_mb = 30.0
"#
    )
}

#[test]
// REG-197: see docs/regressions.md
fn committed_ceilings_match_the_user_approved_set() {
    // The approval recorded in ADR 0006 on 2026-12-06.
    assert_eq!(COMMITTED.settings_open_mb, approved_open_mb());
    assert_eq!(COMMITTED.settings_closed_mb, 24.4);
    assert_eq!(COMMITTED.settings_graphics_mb, 0.0);
    assert_eq!(COMMITTED.settings_first_switch_ms, 17);
    assert_eq!(COMMITTED.settings_first_switch_drops, 1);
    assert_eq!(COMMITTED.settings_preview_ms, 18);
    assert_eq!(COMMITTED.settings_preview_drops, 3);
    assert_eq!(COMMITTED.notch_deep_dormant_mb, 18.0);
    assert_eq!(COMMITTED.notch_warm_dormant_mb, 22.0);
    assert_eq!(COMMITTED.notch_compact_mb, 30.0);
    assert_eq!(COMMITTED.notch_expanded_mb, 46.0);
}

#[test]
fn compiled_constants_equal_the_committed_file() {
    let text = include_str!("../../../release.toml");
    let parsed = ceilings::parse(text).expect("release.toml must parse");
    assert_eq!(
        parsed, COMMITTED,
        "the compiled ceilings and release.toml disagree; rebuild after editing the file"
    );
}

#[test]
fn every_value_comes_from_the_file_text() {
    let parsed = ceilings::parse(&fixture("30.5", "21")).expect("fixture must parse");
    assert_eq!(parsed.settings_open_mb, 30.5);
    assert_eq!(parsed.settings_first_switch_ms, 21);
    assert_eq!(parsed.notch_expanded_mb, 46.0);
}

#[test]
fn a_missing_ceiling_is_refused_instead_of_defaulting() {
    let text = fixture("28.0", "17").replace("open_mb = 28.0\n", "");
    let error = ceilings::parse(&text).expect_err("a missing open_mb must be refused");
    assert!(
        error.to_string().contains("settings.memory.open_mb"),
        "the error must name the missing key, got {error}"
    );
}

#[test]
fn final_refuses_environment_ceiling_overrides() {
    let baseline = ceilings::settings_memory_for_run(true, None, None)
        .expect("final without overrides uses the committed ceilings");
    assert_eq!(baseline.open_mb, approved_open_mb());
    assert_eq!(baseline.closed_mb, 24.4);

    for (open, close, variable) in [
        (Some("30.5"), None, "GLANCE_GATE_OPEN_MB"),
        (None, Some("30.0"), "GLANCE_GATE_CLOSE_MB"),
    ] {
        let error = ceilings::settings_memory_for_run(true, open, close)
            .expect_err("a final run must refuse an environment ceiling");
        assert!(
            error.to_string().contains(variable),
            "the refusal must name {variable}, got {error}"
        );
        assert!(
            error.to_string().contains("release.toml"),
            "the refusal must point at the committed file, got {error}"
        );
    }
}

#[test]
fn development_runs_may_measure_against_a_local_override() {
    let dev = ceilings::settings_memory_for_run(false, Some("29.5"), Some("26.0"))
        .expect("development runs keep the local override");
    assert_eq!(dev.open_mb, 29.5);
    assert_eq!(dev.closed_mb, 26.0);

    let nonsense = ceilings::settings_memory_for_run(false, Some("not-a-number"), None)
        .expect("an invalid development override falls back to the committed value");
    assert_eq!(nonsense.open_mb, approved_open_mb());
}

#[test]
fn the_parsed_shape_is_the_only_copy() {
    // A structural guard: adding a field to the file's ceilings must reach the Rust struct.
    let parsed: Ceilings = ceilings::parse(&fixture("28.0", "17")).expect("fixture must parse");
    assert_eq!(parsed.settings_first_switch_commit_ms, 10);
    assert_eq!(parsed.standard_switch_ms, 9);
    assert_eq!(parsed.standard_switch_drops, 0);
    assert_eq!(parsed.notch_warmed_deep_dormant_mb, 30.0);
}
