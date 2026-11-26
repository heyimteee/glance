use glance_core::focus::{CursorPosition, FocusSnapshot, FrontmostApp};

fn app(pid: i32, bundle: &str) -> FrontmostApp {
    FrontmostApp::new(pid, Some(bundle.into()))
}

fn snapshot(pid: i32, bundle: &str, key_window: Option<u32>, x: f64, y: f64) -> FocusSnapshot {
    FocusSnapshot::new(
        Some(app(pid, bundle)),
        key_window,
        CursorPosition::new(x, y),
        false,
    )
}

#[test]
fn unchanged_focus_evidence_keeps_the_frontmost_app_key_window_and_cursor() {
    let before = snapshot(410, "com.apple.Safari", None, 120.5, 240.25);
    let after = before.clone();

    assert_eq!(before, after);
    assert!(
        before.changed_from(&after).unchanged(),
        "the gate must accept an identical before/after snapshot"
    );
}

#[test]
fn a_different_frontmost_app_fails_the_focus_contract() {
    let before = snapshot(410, "com.apple.Safari", None, 120.5, 240.25);
    let after = snapshot(512, "com.apple.Terminal", None, 120.5, 240.25);
    let change = after.changed_from(&before);

    assert!(change.frontmost_app);
    assert!(!change.key_window);
    assert!(!change.cursor);
    assert!(!change.unchanged());
}

#[test]
fn the_bundle_id_is_part_of_frontmost_identity_when_the_pid_is_recycled() {
    let before = snapshot(410, "com.apple.Safari", None, 0.0, 0.0);
    let after = snapshot(410, "com.example.Other", None, 0.0, 0.0);

    assert!(after.changed_from(&before).frontmost_app);
    assert!(!after.changed_from(&before).unchanged());
}

#[test]
fn a_key_window_change_fails_even_when_the_frontmost_app_does_not_move() {
    let before = snapshot(410, "com.apple.Safari", None, 0.0, 0.0);
    let after = snapshot(410, "com.apple.Safari", Some(77), 0.0, 0.0);
    let change = after.changed_from(&before);

    assert!(!change.frontmost_app);
    assert!(change.key_window);
    assert!(!change.unchanged());
}

#[test]
fn the_cursor_contract_is_exact_not_approximate() {
    let before = snapshot(410, "com.apple.Safari", None, 120.5, 240.25);
    let after = snapshot(410, "com.apple.Safari", None, 120.5001, 240.25);
    let change = after.changed_from(&before);

    assert!(change.cursor);
    assert!(!change.unchanged());
}

#[test]
fn glance_becoming_active_is_focus_evidence() {
    let before = snapshot(410, "com.apple.Safari", None, 0.0, 0.0);
    let after = FocusSnapshot::new(
        Some(app(410, "com.apple.Safari")),
        None,
        CursorPosition::new(0.0, 0.0),
        true,
    );
    let change = after.changed_from(&before);

    assert!(change.active);
    assert!(!change.unchanged());
}

#[test]
fn focus_labels_distinguish_an_app_from_an_unknown_frontmost_state() {
    let known = snapshot(410, "com.apple.Safari", None, 1.0, 2.0);
    assert_eq!(known.frontmost_label(), "410:com.apple.Safari");
    assert_eq!(known.cursor_label(), "(1.0,2.0)");
    assert_eq!(
        FocusSnapshot::default().frontmost_label(),
        "unknown",
        "a missing frontmost app must be visible in GATE_FOCUS"
    );
}
