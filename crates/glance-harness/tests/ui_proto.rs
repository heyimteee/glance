//! Portable ui-foundation-proto acceptance checks (#131/#132).

use std::process::Command;

use serde_json::Value;

#[test]
fn ui_foundation_proto_runner_reports_clean_foundation() {
    let output = Command::new(env!("CARGO_BIN_EXE_glance-harness"))
        .arg("--glance-harness=ui-foundation-proto")
        .output()
        .expect("run glance-harness ui-foundation-proto");
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).expect("valid JSON report");
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(json["invariant_violations"], 0, "{json}");
    assert_eq!(json["completeness_violations"], 0, "{json}");
    assert_eq!(json["handle_violations"], 0, "{json}");
    assert_eq!(json["orphan_handles"], 0, "{json}");
    assert_eq!(json["resize_checks"], 3, "{json}");
    assert_eq!(json["appearance_checks"], 1, "{json}");
    assert_eq!(json["first_frame_checks"], 1, "{json}");
    assert_eq!(json["general_fits_without_scrolling"], true, "{json}");
    assert_eq!(json["two_column_at_1142"], true, "{json}");
    assert_eq!(json["live_updates"], 100, "{json}");
    assert_eq!(json["live_updates_applied"], 100, "{json}");
    assert_eq!(json["live_extra_commits"], 0, "{json}");
    assert_eq!(json["teardown_handles"], 0, "{json}");
    assert_eq!(json["teardown_live_handles"], 0, "{json}");
    assert_eq!(json["cycles"], 10, "{json}");
    assert_eq!(
        json["timed_cycles_ms"]
            .as_array()
            .expect("timed cycles array")
            .len(),
        10,
        "{json}"
    );
}

#[test]
fn notch_layer_proto_runner_reports_clean_native_notch_layer() {
    let output = Command::new(env!("CARGO_BIN_EXE_glance-harness"))
        .arg("--glance-harness=notch-layer-proto")
        .output()
        .expect("run glance-harness notch-layer-proto");
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).expect("valid JSON report");
    assert_eq!(json["ok"], true, "{json}");
    #[cfg(target_os = "macos")]
    let expected_backend = "layer";
    #[cfg(not(target_os = "macos"))]
    let expected_backend = "recording";
    assert_eq!(json["backend"], expected_backend, "{json}");
    assert_eq!(json["cycles"], 10, "{json}");
    assert_eq!(json["invariant_violations"], 0, "{json}");
    assert_eq!(json["handle_violations"], 0, "{json}");
    assert_eq!(json["orphan_handles"], 0, "{json}");
    assert_eq!(json["live_updates"], 1500, "{json}");
    assert_eq!(json["live_updates_applied"], 1500, "{json}");
    assert_eq!(json["live_extra_commits"], 0, "{json}");
    assert_eq!(json["live_diffs"], 0, "{json}");
    assert_eq!(json["shoulder_click_through"], true, "{json}");
    assert_eq!(json["teardown_handles"], 0, "{json}");
    assert_eq!(json["teardown_live_handles"], 0, "{json}");
    assert!(
        json["commits"].as_u64().is_some_and(|commits| commits > 0),
        "{json}"
    );
    assert_eq!(
        json["timed_cycles_ms"]
            .as_array()
            .expect("timed cycles array")
            .len(),
        10,
        "{json}"
    );
}
