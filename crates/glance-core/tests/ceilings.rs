//! One authoritative ceilings file (ADR 0006).
//!
//! `release.toml` is the file the user approves; the product and the gate scripts read the
//! same values. Changing a limit requires a dated ADR amendment and a diff to that file. The
//! assertions below are deliberately literal: they are the written approval, not a
//! recomputation of whatever the file happens to say.
//!
//! Memory limits are ranges: a floor (the development goal) and a maximum (what blocks a
//! release). Below the floor is good, never a failure.

use glance_core::ceilings::{self, COMMITTED, Ceilings, MemoryRange, MemoryVerdict};

fn fixture() -> String {
    String::from(
        r#"
schema = 1

[settings.memory]
open_mb = 33.0
open_floor_mb = 28.0
closed_mb = 29.4
closed_floor_mb = 24.4
graphics_mb = 0.0

[settings.latency]
first_switch_ms = 17
first_switch_drops = 1
first_switch_commit_ms = 10
standard_switch_ms = 9
standard_switch_commit_ms = 9
standard_switch_drops = 0
preview_ms = 28
preview_drops = 3

[notch.memory]
deep_dormant_mb = 23.0
deep_dormant_floor_mb = 18.0
warm_dormant_mb = 27.0
warm_dormant_floor_mb = 22.0
compact_mb = 35.0
compact_floor_mb = 30.0
expanded_mb = 51.0
expanded_floor_mb = 46.0
warmed_deep_dormant_mb = 35.0
warmed_deep_dormant_floor_mb = 30.0
"#,
    )
}

#[test]
// REG-197: see docs/regressions.md
fn committed_ceilings_match_the_user_approved_set() {
    // The approval recorded in ADR 0006 on 2026-12-08: floor - maximum, maximum = floor + 5.
    // Preview visible latency was amended to 28 ms (temporary until v1.5.0) on 2026-12-10 (#120).
    assert_eq!(COMMITTED.settings_open_floor_mb, 28.0);
    assert_eq!(COMMITTED.settings_open_mb, 33.0);
    assert_eq!(COMMITTED.settings_closed_floor_mb, 24.4);
    assert_eq!(COMMITTED.settings_closed_mb, 29.4);
    assert_eq!(COMMITTED.settings_graphics_mb, 0.0);
    assert_eq!(COMMITTED.settings_first_switch_ms, 17);
    assert_eq!(COMMITTED.settings_first_switch_drops, 1);
    assert_eq!(COMMITTED.settings_preview_ms, 28);
    assert_eq!(COMMITTED.settings_preview_drops, 3);
    assert_eq!(COMMITTED.notch_deep_dormant_floor_mb, 18.0);
    assert_eq!(COMMITTED.notch_deep_dormant_mb, 23.0);
    assert_eq!(COMMITTED.notch_warm_dormant_floor_mb, 22.0);
    assert_eq!(COMMITTED.notch_warm_dormant_mb, 27.0);
    assert_eq!(COMMITTED.notch_compact_floor_mb, 30.0);
    assert_eq!(COMMITTED.notch_compact_mb, 35.0);
    assert_eq!(COMMITTED.notch_expanded_floor_mb, 46.0);
    assert_eq!(COMMITTED.notch_expanded_mb, 51.0);
    assert_eq!(COMMITTED.notch_warmed_deep_dormant_floor_mb, 30.0);
    assert_eq!(COMMITTED.notch_warmed_deep_dormant_mb, 35.0);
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
    let text = fixture()
        .replace("open_mb = 33.0", "open_mb = 30.5")
        .replace("first_switch_ms = 17", "first_switch_ms = 21");
    let parsed = ceilings::parse(&text).expect("fixture must parse");
    assert_eq!(parsed.settings_open_mb, 30.5);
    assert_eq!(parsed.settings_open_floor_mb, 28.0);
    assert_eq!(parsed.settings_first_switch_ms, 21);
    assert_eq!(parsed.notch_expanded_mb, 51.0);
    assert_eq!(parsed.notch_expanded_floor_mb, 46.0);
}

#[test]
fn a_missing_ceiling_is_refused_instead_of_defaulting() {
    let text = fixture().replace("open_mb = 33.0\n", "");
    let error = ceilings::parse(&text).expect_err("a missing open_mb must be refused");
    assert!(
        error.to_string().contains("settings.memory.open_mb"),
        "the error must name the missing key, got {error}"
    );
}

// REG-T176-1: see docs/regressions.md
#[test]
fn a_missing_floor_is_refused_instead_of_defaulting() {
    let text = fixture().replace("open_floor_mb = 28.0\n", "");
    let error = ceilings::parse(&text).expect_err("a missing open_floor_mb must be refused");
    assert!(
        error.to_string().contains("settings.memory.open_floor_mb"),
        "the error must name the missing key, got {error}"
    );
}

// REG-T176-1: see docs/regressions.md
#[test]
fn a_floor_above_its_maximum_is_refused_by_name() {
    let text = fixture().replace("open_floor_mb = 28.0", "open_floor_mb = 34.0");
    let error = ceilings::parse(&text).expect_err("a floor above its maximum must be refused");
    let message = error.to_string();
    assert!(
        message.contains("settings.memory.open_floor_mb")
            && message.contains("settings.memory.open_mb"),
        "the error must name both keys, got {error}"
    );
}

#[test]
fn memory_range_classifies_floor_and_maximum() {
    let range = MemoryRange::new(28.0, 33.0);
    assert_eq!(range.classify(27.99), MemoryVerdict::Within);
    assert_eq!(range.classify(28.0), MemoryVerdict::Within);
    assert_eq!(range.classify(28.01), MemoryVerdict::AboveFloor);
    assert_eq!(range.classify(33.0), MemoryVerdict::AboveFloor);
    assert_eq!(range.classify(33.01), MemoryVerdict::Over);
    assert!(range.classify(27.0).passed());
    assert!(range.classify(33.0).passed());
    assert!(!range.classify(33.01).passed());
    assert_eq!(MemoryVerdict::Within.label(), "within");
    assert_eq!(MemoryVerdict::AboveFloor.label(), "above_floor");
    assert_eq!(MemoryVerdict::Over.label(), "over");

    // Every range line carries the distance to the floor, in either direction.
    assert_eq!(
        range.gate_line("settings_open", 28.30),
        "GATE_RANGE name=settings_open measured_mb=28.30 floor_mb=28.00 max_mb=33.00 over_floor_mb=0.30 verdict=above_floor"
    );
    assert_eq!(
        range.gate_line("settings_open", 26.60),
        "GATE_RANGE name=settings_open measured_mb=26.60 floor_mb=28.00 max_mb=33.00 under_floor_mb=1.40 verdict=within"
    );
    assert_eq!(
        range.gate_line("settings_open", 33.40),
        "GATE_RANGE name=settings_open measured_mb=33.40 floor_mb=28.00 max_mb=33.00 over_floor_mb=5.40 verdict=over"
    );
}

#[test]
fn final_refuses_environment_ceiling_overrides() {
    let baseline = ceilings::settings_memory_for_run(true, None, None)
        .expect("final without overrides uses the committed ceilings");
    assert_eq!(baseline.open_mb, 33.0);
    assert_eq!(baseline.open_floor_mb, 28.0);
    assert_eq!(baseline.closed_mb, 29.4);
    assert_eq!(baseline.closed_floor_mb, 24.4);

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
    assert_eq!(dev.open_floor_mb, 28.0);
    assert_eq!(dev.closed_mb, 26.0);
    assert_eq!(dev.closed_floor_mb, 24.4);

    let nonsense = ceilings::settings_memory_for_run(false, Some("not-a-number"), None)
        .expect("an invalid development override falls back to the committed value");
    assert_eq!(nonsense.open_mb, 33.0);
    assert_eq!(nonsense.open_floor_mb, 28.0);
}

#[test]
fn the_parsed_shape_is_the_only_copy() {
    // A structural guard: adding a field to the file's ceilings must reach the Rust struct.
    let parsed: Ceilings = ceilings::parse(&fixture()).expect("fixture must parse");
    assert_eq!(parsed.settings_first_switch_commit_ms, 10);
    assert_eq!(parsed.standard_switch_ms, 9);
    assert_eq!(parsed.standard_switch_drops, 0);
    assert_eq!(parsed.notch_warmed_deep_dormant_mb, 35.0);
    assert_eq!(parsed.notch_warmed_deep_dormant_floor_mb, 30.0);
}
