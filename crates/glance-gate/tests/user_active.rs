//! Source guards for the user-active attribution. The Swift scenario needs macOS to run, so the
//! contract is pinned here: the detector is the authority, only `pid == 0` hardware input is
//! proof, any process-posted event (`pid != 0`) is a harness violation, and only an unchanged
//! cursor/front app may pass.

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
        "processPosted",
        "user_input_source",
    ] {
        assert!(text.contains(needle), "the scenario misses {needle}");
    }
    assert!(
        text.contains("processPosted { return .harness }"),
        "a process-posted event must stay a harness failure"
    );
    assert!(
        text.contains("if processPosted { return .harness }\n    if !moved { return .none }"),
        "a process-posted event must fail even when the cursor did not end moved"
    );
    assert!(
        text.contains("<= 3.0"),
        "a cursor move needs a movement event ending at the new position"
    );
}

#[test]
fn only_an_unchanged_cursor_and_front_app_may_pass() {
    let text = source("tools/vsession/scenario/Sources/Scenarios.swift");
    for needle in [
        "check(\"real_cursor_unchanged\", cursorChange == .none",
        "check(\"front_app_unchanged\", frontChange == .none",
    ] {
        assert!(text.contains(needle), "the scenario misses {needle}");
    }
    assert!(
        !text.contains("cursorChange != .harness"),
        "a user cursor move must fail the check, not pass it"
    );
    assert!(
        !text.contains("frontChange != .harness"),
        "a user front-app change must fail the check, not pass it"
    );
}

#[test]
fn only_pid_zero_hardware_events_are_proof_and_any_process_post_is_harness() {
    let text = source("tools/vsession/scenario/Sources/Scenarios.swift");
    for needle in ["$0.pid == 0", "$0.pid != 0"] {
        assert!(
            text.contains(needle),
            "the scenario must separate hardware pid 0 from process-posted pids: misses {needle}"
        );
    }
    for forbidden in [
        "ownUntagged",
        "$0.pid == getpid()",
        "$0.pid != getpid()",
        "$0.pid == session.pid",
    ] {
        assert!(
            !text.contains(forbidden),
            "the scenario still trusts a process pid: {forbidden}"
        );
    }
}

#[test]
fn the_scenario_self_test_covers_process_posted_and_hardware_events() {
    let text = source("tools/vsession/scenario/Sources/Scenarios.swift");
    for needle in [
        "detector-process-move",
        "detector-process-and-hardware",
        "detector-hardware-move",
        "detector-process-posted-no-move",
        "detector-front-process",
        "detector-front-hardware",
        "hardware-count",
    ] {
        assert!(
            text.contains(needle),
            "the safety self-test misses the case {needle}"
        );
    }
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

#[test]
fn the_runner_and_prepare_require_a_live_detector_before_excusing_a_failure() {
    let run = source("crates/glance-gate/src/run.rs");
    assert!(
        run.contains("user_input_alive"),
        "the runner must check the detector is alive before an invalid outcome"
    );
    let guard = source("crates/glance-gate/src/guard.rs");
    assert!(
        guard.contains("fn user_input_alive"),
        "the guard seam must expose the detector's liveness"
    );
    let prepare = source("crates/glance-gate/src/prepare.rs");
    assert!(
        prepare.contains("user_input_alive"),
        "the hidden chain retry must check the detector is alive"
    );
}
