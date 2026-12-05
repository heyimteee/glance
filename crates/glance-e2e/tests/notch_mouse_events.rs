//! Regression: synthetic AppKit mouseEntered/Exited/moved sequences must never abort, including
//! while an expand/collapse is in flight. The harness schedules tracking callbacks after the
//! state borrow, matching AppKit's event-loop delivery.

#![cfg(target_os = "macos")]

// REG-030: see docs/regressions.md
use std::time::Duration;

use glance_e2e::live::LiveAppDriver;
use glance_e2e::{NotchDriver, NotchPhase, PlatformEvent};

#[test]
fn mouse_entered_exited_moved_are_safe_across_expand_and_collapse() {
    if std::env::var("GLANCE_E2E_DRIVER").as_deref() != Ok("live") {
        eprintln!("notch_mouse_events: skipped (GLANCE_E2E_DRIVER != live)");
        return;
    }
    let mut driver = LiveAppDriver::new();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    driver.advance(Duration::from_millis(140));
    assert_eq!(driver.phase(), NotchPhase::ExpandedNotch);

    for _ in 0..5 {
        driver.send_mouse("entered", 340.0, 10.0);
        driver.send_mouse("moved", 340.0, 20.0);
        driver.send_mouse("exited", 340.0, 20.0);
        driver.send_mouse("moved", 340.0, 10.0);
    }
    std::thread::sleep(Duration::from_millis(120));
    driver.refresh_now();
    assert_eq!(driver.phase(), NotchPhase::ExpandedNotch);

    // Re-entrant window: deliver tracking callbacks while the collapse is starting.
    driver.dispatch(PlatformEvent::EscapePressed);
    for _ in 0..5 {
        driver.send_mouse("entered", 340.0, 10.0);
        driver.send_mouse("exited", 340.0, 10.0);
    }
    driver.advance(Duration::from_millis(350));
    assert_eq!(driver.phase(), NotchPhase::WarmDormant);
    driver.send_mouse("moved", 340.0, 10.0);
    assert_eq!(driver.phase(), NotchPhase::WarmDormant);
}
