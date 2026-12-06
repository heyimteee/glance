//! Fixtures for the hidden-gate guard: a virtual-session run must add no on-screen window and
//! must never make the test process frontmost.
//!
//! The window lists are recorded shapes from the #147 on-screen matrix run: Finder frontmost and
//! the Settings window owned by the test pid sitting at the visible bottom-left. They are plain
//! data, so the guard can be proven red on Linux without ever opening a real window.

use glance_core::focus::FrontmostApp;
use glance_core::hidden_gate::{
    HiddenGate, HiddenGatePhase, HiddenGateSnapshot, HiddenGateViolation, OnScreenWindow,
};

const TEST_PID: i32 = 4242;
const FINDER_PID: i32 = 410;
const DISCORD_PID: i32 = 512;

fn finder() -> FrontmostApp {
    FrontmostApp::new(FINDER_PID, Some(String::from("com.apple.finder")))
}

fn discord() -> FrontmostApp {
    FrontmostApp::new(DISCORD_PID, Some(String::from("com.hnc.Discord")))
}

/// The user's normal desktop before the harness starts. The recorder was the user's own macOS
/// window list: Finder's desktop is not in `optionOnScreenOnly`; Discord and a document window
/// are ordinary on-screen apps.
fn quiet_desktop() -> HiddenGateSnapshot {
    HiddenGateSnapshot::new(
        Some(finder()),
        vec![
            OnScreenWindow::new(101, DISCORD_PID),
            OnScreenWindow::new(102, DISCORD_PID),
            OnScreenWindow::new(201, 777),
        ],
    )
}

/// The #147 failure: the Settings window (window 771) is owned by the test pid and AppKit reports
/// it on screen at the visible bottom-left of the real display.
fn settings_on_screen() -> HiddenGateSnapshot {
    HiddenGateSnapshot::new(
        Some(finder()),
        vec![
            OnScreenWindow::new(101, DISCORD_PID),
            OnScreenWindow::new(102, DISCORD_PID),
            OnScreenWindow::new(201, 777),
            OnScreenWindow::new(771, TEST_PID),
        ],
    )
}

#[test]
fn a_hidden_run_with_no_test_window_and_the_same_frontmost_app_passes() {
    let mut gate = HiddenGate::new(TEST_PID, quiet_desktop());
    assert_eq!(
        gate.observe(HiddenGatePhase::During, &quiet_desktop()),
        None,
        "a below-wallpaper run adds no window and keeps the user's front app"
    );
    let report = gate.finish(quiet_desktop());

    assert!(report.is_hidden(), "report: {}", report.summary());
    assert_eq!(report.violation(), None);
    assert!(!report.frontmost_changed());
    assert!(!report.windows_changed());
    assert_eq!(report.samples(), 3, "before, during and after are sampled");
}

#[test]
fn a_test_window_in_the_recorded_window_list_fails_the_hidden_gate() {
    let mut gate = HiddenGate::new(TEST_PID, quiet_desktop());
    let violation = gate.observe(HiddenGatePhase::During, &settings_on_screen());

    assert_eq!(
        violation,
        Some(HiddenGateViolation::TestWindowOnScreen {
            phase: HiddenGatePhase::During,
            window_id: 771,
        }),
        "window 771 belongs to the test pid, so the hidden gate must name it"
    );
    let report = gate.finish(quiet_desktop());
    assert!(!report.is_hidden());
    assert!(report.summary().contains("window 771"));
}

#[test]
fn a_transient_activation_fails_even_when_the_process_deactivates_by_close() {
    // This is the #147 shape: the synthetic click activates the test process mid-scenario and
    // the close deactivates it again, so a before/after-only guard sees nothing.
    let activated = HiddenGateSnapshot::new(
        Some(FrontmostApp::new(
            TEST_PID,
            Some(String::from("com.apple.dt.Xcode")),
        )),
        vec![
            OnScreenWindow::new(101, DISCORD_PID),
            // Below-wallpaper windows are absent from the on-screen list even when visible: the
            // activation, not a window, is the failure this fixture records.
        ],
    );
    let mut gate = HiddenGate::new(TEST_PID, quiet_desktop());
    assert_eq!(
        gate.observe(HiddenGatePhase::During, &activated),
        Some(HiddenGateViolation::TestProcessFrontmost {
            phase: HiddenGatePhase::During,
        }),
        "the guard must fail on a mid-run activation the end snapshot has already forgotten"
    );
    let report = gate.finish(quiet_desktop());

    assert!(!report.is_hidden());
    assert!(
        !report.frontmost_changed(),
        "the end snapshot matches again"
    );
    assert!(report.summary().contains("frontmost"));
}

#[test]
fn a_user_app_switch_is_recorded_but_is_not_a_hidden_gate_violation() {
    // The hidden tier runs while the user works; the user switching to Discord is not the
    // harness activating itself. The report records the change for the gate log.
    let user_moved_on = HiddenGateSnapshot::new(
        Some(discord()),
        vec![
            OnScreenWindow::new(101, DISCORD_PID),
            OnScreenWindow::new(102, DISCORD_PID),
            OnScreenWindow::new(201, 777),
        ],
    );
    let mut gate = HiddenGate::new(TEST_PID, quiet_desktop());
    assert_eq!(gate.observe(HiddenGatePhase::During, &user_moved_on), None);
    let report = gate.finish(user_moved_on);

    assert!(report.is_hidden(), "report: {}", report.summary());
    assert!(
        report.frontmost_changed(),
        "the gate log must tell the truth"
    );
    assert!(!report.windows_changed());
}

#[test]
fn a_user_window_change_is_recorded_but_is_not_a_hidden_gate_violation() {
    let user_opened_a_window = HiddenGateSnapshot::new(
        Some(finder()),
        vec![
            OnScreenWindow::new(101, DISCORD_PID),
            OnScreenWindow::new(102, DISCORD_PID),
            OnScreenWindow::new(201, 777),
            OnScreenWindow::new(202, 777),
        ],
    );
    let mut gate = HiddenGate::new(TEST_PID, quiet_desktop());
    assert_eq!(
        gate.observe(HiddenGatePhase::During, &user_opened_a_window),
        None
    );
    let report = gate.finish(user_opened_a_window);

    assert!(report.is_hidden(), "report: {}", report.summary());
    assert!(!report.frontmost_changed());
    assert!(report.windows_changed(), "the gate log must tell the truth");
}

#[test]
fn a_baseline_that_already_shows_the_test_process_fails_closed() {
    let already_active = HiddenGateSnapshot::new(
        Some(FrontmostApp::new(TEST_PID, None)),
        vec![OnScreenWindow::new(771, TEST_PID)],
    );
    let gate = HiddenGate::new(TEST_PID, already_active.clone());
    let report = gate.finish(already_active);

    assert!(!report.is_hidden());
    assert_eq!(
        report.violation(),
        Some(&HiddenGateViolation::TestProcessFrontmost {
            phase: HiddenGatePhase::Before,
        }),
        "activation is checked before the first test window as well"
    );
}

#[test]
fn an_unknown_frontmost_app_fails_closed() {
    let unknown = HiddenGateSnapshot::new(None, Vec::new());
    let gate = HiddenGate::new(TEST_PID, unknown.clone());
    let report = gate.finish(unknown);

    assert!(!report.is_hidden());
    assert_eq!(
        report.violation(),
        Some(&HiddenGateViolation::FrontmostUnknown {
            phase: HiddenGatePhase::Before,
        }),
        "the gate cannot certify a run when the frontmost app is unknown"
    );
}
