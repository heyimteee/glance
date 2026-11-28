//! Live window observability proof: the real app's AppKit window frame, visibility, alpha,
//! input flag, focus and footprint across the lifecycle. Runs only with the live driver.

#![cfg(target_os = "macos")]

use std::time::Duration;

use glance_e2e::live::LiveAppDriver;
use glance_e2e::{NotchDriver, NotchPhase, PlatformEvent};

#[test]
fn live_window_and_focus_evidence_follow_the_phase() {
    if std::env::var("GLANCE_E2E_DRIVER").as_deref() != Ok("live") {
        eprintln!("live_window: skipped (GLANCE_E2E_DRIVER != live)");
        return;
    }
    let mut driver = LiveAppDriver::new();
    assert_eq!(driver.phase(), NotchPhase::WarmDormant);
    assert!(driver.window_is_visible(), "warm panel is ordered in");
    assert!(driver.window_alpha().is_some_and(|alpha| alpha > 0.9));
    assert_eq!(
        driver.window_frame().map(|frame| (frame.2, frame.3)),
        Some((680.0, 44.0))
    );
    assert!(driver.window_ignores_mouse().is_some());
    assert!(driver.focus_unchanged());
    assert!(driver.footprint_mb() > 0.0);

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    driver.advance(Duration::from_millis(140));
    assert_eq!(driver.phase(), NotchPhase::ExpandedNotch);
    assert_eq!(
        driver.window_frame().map(|frame| (frame.2, frame.3)),
        Some((680.0, 220.0))
    );
    assert!(driver.window_alpha().is_some_and(|alpha| alpha > 0.9));
    assert!(driver.focus_unchanged());
    assert_ne!(
        driver.window_is_key(),
        Some(true),
        "hover must not take the key window"
    );

    driver.dispatch(PlatformEvent::TrayAction(
        glance_e2e::TrayAction::OpenSettings,
    ));
    std::thread::sleep(Duration::from_millis(600));
    driver.refresh_now();
    let frame = driver.settings_frame().expect("settings window frame");
    let origin = driver
        .settings_visible_origin()
        .expect("visibleFrame origin");
    assert!(
        (frame.0 - origin.0).abs() < 1.0,
        "settings x={} expected {}",
        frame.0,
        origin.0
    );
    assert!(
        (frame.1 - origin.1).abs() < 1.0,
        "settings y={} expected {}",
        frame.1,
        origin.1
    );

    driver.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(driver.phase(), NotchPhase::DeepDormant);
    assert!(
        driver.window_frame().is_none(),
        "deep dormant parks the panel"
    );
    assert!(driver.focus_unchanged());
}
