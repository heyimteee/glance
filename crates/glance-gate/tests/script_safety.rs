//! Source guards for the two Swift scripts this branch changes. The scripts need macOS to run,
//! so the structural contract is pinned here: the harness event tag, the WindowServer owner check,
//! the signal restore and the keyboard guard cannot disappear silently.

use std::path::PathBuf;

fn script(name: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join("scripts").join(name)).expect("script")
}

#[test]
fn the_level_order_click_is_tagged_and_checks_the_window_owner_first() {
    let text = script("settings-level-order.swift");
    assert!(text.contains("0x474C4E48"), "the detector tag is missing");
    assert!(
        text.contains("eventSourceUserData"),
        "the click is not tagged for the listen-only detector"
    );
    assert!(
        text.contains("onScreenWindows().first(where:")
            && text.contains("!isSystemChromeOverlay($0) && $0.bounds.contains(clickPoint)")
            && text.contains("guard window.layer >= dock else { return false }"),
        "the click point's WindowServer owner is not checked (and non-system overlays must not be skipped)"
    );
    assert!(
        text.contains("owner == peerPid"),
        "a foreign window at the click point must abort before posting"
    );
    for signal in ["SIGINT", "SIGTERM", "SIGHUP"] {
        assert!(text.contains(signal), "{signal} is not handled");
    }
    assert!(
        text.contains("NSRunningApplication(processIdentifier: pid)?.terminate()"),
        "every exit path must end the exact peer/dev app"
    );
}

#[test]
fn the_real_input_keyboard_guard_and_user_return_are_present() {
    let text = script("real_input_gate.swift");
    assert!(
        text.contains("guardedKeys") && text.contains("frontmostBundle()"),
        "Tab/Esc/arrow/Return are posted without a front-app check"
    );
    assert!(
        text.contains("keyboard_not_ours"),
        "the keyboard guard does not abort when a foreign app is front"
    );
    assert!(
        text.contains("user_returned") && text.contains("releasing held input only"),
        "a returning user's cursor is still warped back"
    );
    assert!(
        text.contains("harnessEventTag"),
        "the real-input events are not tagged"
    );
}

#[test]
fn the_hidden_chain_uses_the_shipped_no_settings_qa_focus_path() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let main = std::fs::read_to_string(root.join("tools/vsession/scenario/Sources/main.swift"))
        .expect("scenario main.swift");
    let scenarios =
        std::fs::read_to_string(root.join("tools/vsession/scenario/Sources/Scenarios.swift"))
            .expect("scenario Scenarios.swift");
    assert!(
        main.contains("settingsQa: settingsQa")
            && main.contains("--no-settings-qa cannot be combined with --activation-debug"),
        "scenario main.swift must forward settingsQa and reject --activation-debug with --no-settings-qa"
    );
    assert!(
        scenarios.contains("settings_open_stays_non_key")
            && scenarios.contains("click_makes_settings_key")
            && scenarios.contains("ensureInactiveForUserOpen"),
        "Scenarios.swift must assert non-key open while inactive and key handover after click (#175)"
    );
}
