//! Fixtures for the hidden-gate guard: a virtual-session run must add no user-visible window and
//! must never make the test process frontmost.
//!
//! The window lists are recorded shapes from the #147 on-screen matrix run: Finder frontmost and
//! the Settings window owned by the test pid sitting at the visible bottom-left. The layers are
//! the measured virtual-session band (`base = CGWindowLevelForKey(kCGMinimumWindowLevelKey)`, a
//! wallpaper layer above it), so the rules can be proven red on Linux without opening a window.

use glance_core::focus::FrontmostApp;
use glance_core::hidden_gate::{
    HiddenBand, HiddenGate, HiddenGatePhase, HiddenGateSnapshot, HiddenGateViolation,
    OnScreenWindow,
};

const TEST_PID: i32 = 4242;
const FINDER_PID: i32 = 410;
const DISCORD_PID: i32 = 512;
/// Measured `hidden_base` in the virtual session on macOS 27.2.1 (`vp.jsonl`).
const BAND_BASE: i32 = -2_147_483_643;
/// A wallpaper layer above the minimum level; the virtual session requires `base + 7 < lowest`.
const LOWEST_WALLPAPER: i32 = -2_147_483_623;

fn band() -> HiddenBand {
    HiddenBand::new(BAND_BASE, LOWEST_WALLPAPER)
}

fn finder() -> FrontmostApp {
    FrontmostApp::new(FINDER_PID, Some(String::from("com.apple.finder")))
}

fn discord() -> FrontmostApp {
    FrontmostApp::new(DISCORD_PID, Some(String::from("com.hnc.Discord")))
}

fn window(id: u64, pid: i32, layer: i32) -> OnScreenWindow {
    OnScreenWindow::new(id, pid, layer, 720.0, 500.0, 1.0)
}

/// The user's normal desktop before the harness starts: ordinary app windows at layer 0.
fn quiet_desktop() -> HiddenGateSnapshot {
    HiddenGateSnapshot::new(
        Some(finder()),
        vec![
            window(101, DISCORD_PID, 0),
            window(102, DISCORD_PID, 0),
            window(201, 777, 0),
        ],
    )
}

/// The #147 failure: the Settings window is owned by the test pid and sits at layer 0, the
/// normal window level at the visible bottom-left of the real display.
fn settings_on_screen() -> HiddenGateSnapshot {
    HiddenGateSnapshot::new(
        Some(finder()),
        vec![
            window(101, DISCORD_PID, 0),
            window(102, DISCORD_PID, 0),
            window(201, 777, 0),
            OnScreenWindow::new(771, TEST_PID, 0, 1100.0, 760.0, 1.0),
        ],
    )
}

/// A correctly hidden test window: same pid and on-screen entry, but inside the session band.
fn settings_below_wallpaper() -> HiddenGateSnapshot {
    HiddenGateSnapshot::new(
        Some(finder()),
        vec![
            window(101, DISCORD_PID, 0),
            window(102, DISCORD_PID, 0),
            window(201, 777, 0),
            window(771, TEST_PID, BAND_BASE + 1),
        ],
    )
}

#[test]
fn a_hidden_run_with_no_test_window_and_the_same_frontmost_app_passes() {
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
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
    assert_eq!(report.band(), band());
}

// REG-T148-1: see docs/regressions.md
#[test]
fn a_window_at_the_normal_level_fails_and_names_pid_layer_size_and_alpha() {
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
    let expected = OnScreenWindow::new(771, TEST_PID, 0, 1100.0, 760.0, 1.0);
    let violation = gate.observe(HiddenGatePhase::During, &settings_on_screen());

    assert_eq!(
        violation,
        Some(HiddenGateViolation::TestWindowOutsideBand {
            phase: HiddenGatePhase::During,
            band: band(),
            windows: vec![expected],
        }),
        "window 771 at layer 0 is user-visible; the failure must carry its evidence"
    );
    let report = gate.finish(quiet_desktop());
    assert!(!report.is_hidden());
    let summary = report.summary();
    assert!(summary.contains("771 pid=4242 layer=0"), "{summary}");
    assert!(summary.contains("size=1100x760 alpha=1.00"), "{summary}");
}

#[test]
fn a_test_window_inside_the_virtual_session_band_is_hidden() {
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
    assert_eq!(
        gate.observe(HiddenGatePhase::During, &settings_below_wallpaper()),
        None,
        "a test window at base+1 is below the wallpaper and is the hidden tier, not a failure"
    );
    let report = gate.finish(settings_below_wallpaper());
    assert!(report.is_hidden(), "report: {}", report.summary());
    assert!(
        report.windows_changed(),
        "the window list changed, as expected"
    );
}

#[test]
fn the_band_edges_are_exclusive_above_and_inclusive_below() {
    // The lowest wallpaper layer is user-visible, so a test window there fails.
    let at_wallpaper = HiddenGateSnapshot::new(
        Some(finder()),
        vec![window(771, TEST_PID, LOWEST_WALLPAPER)],
    );
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
    assert!(matches!(
        gate.observe(HiddenGatePhase::During, &at_wallpaper),
        Some(HiddenGateViolation::TestWindowOutsideBand { .. })
    ));

    // Below the session base is not the session's band either; fail closed.
    let below_base =
        HiddenGateSnapshot::new(Some(finder()), vec![window(771, TEST_PID, BAND_BASE - 1)]);
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
    assert!(matches!(
        gate.observe(HiddenGatePhase::During, &below_base),
        Some(HiddenGateViolation::TestWindowOutsideBand { .. })
    ));

    // Exactly the base is inside.
    let at_base = HiddenGateSnapshot::new(Some(finder()), vec![window(771, TEST_PID, BAND_BASE)]);
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
    assert_eq!(gate.observe(HiddenGatePhase::During, &at_base), None);
}

#[test]
fn a_failure_records_every_test_owned_window_not_only_the_first() {
    let mixed = HiddenGateSnapshot::new(
        Some(finder()),
        vec![
            window(770, TEST_PID, BAND_BASE + 2),
            window(771, TEST_PID, 0),
            window(772, TEST_PID, BAND_BASE + 3),
        ],
    );
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
    let violation = gate.observe(HiddenGatePhase::During, &mixed);
    let Some(HiddenGateViolation::TestWindowOutsideBand { windows, .. }) = violation else {
        panic!("expected a test-window violation, got {violation:?}");
    };
    assert_eq!(windows.len(), 3);
    let mut ids: Vec<u64> = windows.iter().map(|window| window.window_id).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![770, 771, 772]);
}

// REG-T148-1: see docs/regressions.md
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
            OnScreenWindow::new(101, DISCORD_PID, 0, 720.0, 500.0, 1.0),
            // The Settings window itself is below the wallpaper in this sample; the activation,
            // not a window, is the failure this fixture records.
        ],
    );
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
    assert_eq!(
        gate.observe(HiddenGatePhase::During, &activated),
        Some(HiddenGateViolation::TestProcessFrontmost {
            phase: HiddenGatePhase::During,
            pid: TEST_PID,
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
            OnScreenWindow::new(101, DISCORD_PID, 0, 720.0, 500.0, 1.0),
            OnScreenWindow::new(102, DISCORD_PID, 0, 720.0, 500.0, 1.0),
            OnScreenWindow::new(201, 777, 0, 720.0, 500.0, 1.0),
        ],
    );
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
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
            OnScreenWindow::new(101, DISCORD_PID, 0, 720.0, 500.0, 1.0),
            OnScreenWindow::new(102, DISCORD_PID, 0, 720.0, 500.0, 1.0),
            OnScreenWindow::new(201, 777, 0, 720.0, 500.0, 1.0),
            OnScreenWindow::new(202, 777, 0, 720.0, 500.0, 1.0),
        ],
    );
    let mut gate = HiddenGate::new(TEST_PID, band(), quiet_desktop());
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
        vec![window(771, TEST_PID, BAND_BASE + 1)],
    );
    let gate = HiddenGate::new(TEST_PID, band(), already_active.clone());
    let report = gate.finish(already_active);

    assert!(!report.is_hidden());
    assert_eq!(
        report.violation(),
        Some(&HiddenGateViolation::TestProcessFrontmost {
            phase: HiddenGatePhase::Before,
            pid: TEST_PID,
        }),
        "activation is checked before the first test window as well"
    );
}

#[test]
fn an_unknown_frontmost_app_fails_closed() {
    let unknown = HiddenGateSnapshot::new(None, Vec::new());
    let gate = HiddenGate::new(TEST_PID, band(), unknown.clone());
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
