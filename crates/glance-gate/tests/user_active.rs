//! Source guards for the user-active attribution. The Swift scenario needs macOS to run, so the
//! contract is pinned here: the detector is the authority, a movement must end at the new cursor,
//! an untagged event from the scenario process is a harness bug, and the fallback stays strict.

use std::path::PathBuf;

fn source(name: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(name)).expect("source")
}

#[test]
fn the_scenario_uses_the_listen_only_detector_for_cursor_and_front() {
    let text = source("tools/vsession/scenario/Sources/Scenarios.swift");
    for needle in [
        "GLANCE_USER_INPUT_WATCH",
        "attributeCursorWithDetector",
        "attributeFrontWithDetector",
        "movementTypes",
        "ownUntagged",
        "user_input_source",
    ] {
        assert!(text.contains(needle), "the scenario misses {needle}");
    }
    assert!(
        text.contains("ownUntagged { return .harness }"),
        "an untagged event from the scenario process must stay a harness failure"
    );
    assert!(
        text.contains("$0.pid == session.pid"),
        "an untagged event from the test app must also stay a harness failure"
    );
    assert!(
        text.contains("<= 3.0"),
        "a cursor move needs a movement event ending at the new position"
    );
}

#[test]
fn the_runner_passes_one_watch_to_every_hidden_stage() {
    let text = source("crates/glance-gate/src/run.rs");
    assert!(text.contains("start_user_input"));
    assert!(text.contains("set_user_input_watch"));
    let process = source("crates/glance-gate/src/process.rs");
    assert!(process.contains("GLANCE_USER_INPUT_WATCH"));
    assert!(
        text.contains("StageOutcome::Invalid"),
        "an invalid attempt is a first-class outcome"
    );
}
