use std::time::Duration;

use glance_core::display::{DisplayGeometry, NotchDimensions, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn external_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "EXTERNAL-UUID".into(),
        display_id: 99,
        name: Some("External Monitor".into()),
        frame: Rect::new(0.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(0.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: true,
    }
}

#[test]
fn startup_targets_primary_display_with_detected_hardware_notch_and_zero_idle_timers() {
    let platform = FakePlatform::new(vec![macbook_display()]);
    let session = NotchSession::start(NotchConfig::default(), platform);

    assert_eq!(session.machine().phase(), NotchPhase::Closed);
    assert_eq!(session.machine().geometry().width, 202.0);
    assert_eq!(session.machine().geometry().height, 38.0);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::SetOverlayDisplay {
            display_id: Some(42)
        }]
    );
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn hovering_with_configured_delay_expands_and_requests_keys_when_timer_fires() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(220),
        leave_delay: Duration::from_millis(300),
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::Closed);

    let (_, delay) = session
        .platform()
        .pending_timer(TimerKind::HoverEnter)
        .expect("hover-enter timer scheduled");
    assert_eq!(delay, Duration::from_millis(220));

    session.platform_mut().clear_commands();
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::HoverEnter)
        .expect("pending hover-enter timer fires");
    session.dispatch(fired);

    assert_eq!(session.machine().phase(), NotchPhase::Expanded);
    assert_eq!(session.machine().dimensions(), NotchDimensions::expanded());
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RequestOverlayKeys]
    );
    assert!(session.platform().pending_timers().is_empty());
    assert!(!session.machine().has_pending_timers());
}

#[test]
fn leaving_before_hover_delay_cancels_timer_and_fences_stale_fire() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::from_millis(250),
            leave_delay: Duration::from_millis(300),
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    let (stale_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::HoverEnter)
        .expect("hover-enter timer scheduled");

    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::CancelTimer {
                kind: TimerKind::HoverEnter
            })
    );
    assert!(session.platform().pending_timers().is_empty());

    // Even if a stale timer event arrives late from the OS loop, attempt fencing rejects it.
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::HoverEnter,
        attempt: stale_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::Closed);
}

#[test]
fn zero_hover_delay_expands_immediately_without_scheduling_timer() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::ZERO,
            leave_delay: Duration::from_millis(300),
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::PointerEnteredNotch);

    assert_eq!(session.machine().phase(), NotchPhase::Expanded);
    assert!(session.platform().pending_timers().is_empty());
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RequestOverlayKeys]
    );
}

#[test]
fn leaving_expanded_notch_collapses_after_grace_delay_unless_pointer_reenters() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::ZERO,
            leave_delay: Duration::from_millis(300),
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::Expanded);
    session.platform_mut().clear_commands();

    // Pointer leaves -> schedules leave grace timer.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::Expanded);
    let (first_attempt, delay) = session
        .platform()
        .pending_timer(TimerKind::HoverLeave)
        .expect("hover-leave timer scheduled");
    assert_eq!(delay, Duration::from_millis(300));

    // Re-entering before grace expires cancels collapse and fences the old attempt.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(session.platform().pending_timers().is_empty());
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::HoverLeave,
        attempt: first_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::Expanded);

    // Leaving again and letting the new timer fire collapses cleanly.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    let (second_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::HoverLeave)
        .expect("second hover-leave timer scheduled");
    assert_ne!(first_attempt, second_attempt);

    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("second hover-leave timer fires");
    session.dispatch(fired);
    assert_eq!(session.machine().phase(), NotchPhase::Closed);
    assert!(session.platform().pending_timers().is_empty());
    assert!(!session.machine().has_pending_timers());
}

#[test]
fn clicking_toggles_notch_and_cancels_in_flight_timers() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::from_millis(250),
            leave_delay: Duration::from_millis(300),
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );

    // Clicking while hover timer is pending expands immediately and cancels the timer.
    session.dispatch(PlatformEvent::NotchClicked);
    assert_eq!(session.machine().phase(), NotchPhase::Expanded);
    assert!(session.platform().pending_timers().is_empty());

    // Clicking again while expanded collapses cleanly even if still hovered.
    session.dispatch(PlatformEvent::NotchClicked);
    assert_eq!(session.machine().phase(), NotchPhase::Closed);
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn escape_collapses_expanded_notch_and_is_noop_when_closed() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::Closed);
    assert!(session.platform().commands().is_empty());

    session.dispatch(PlatformEvent::NotchClicked);
    assert_eq!(session.machine().phase(), NotchPhase::Expanded);
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_some()
    );

    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::Closed);
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn displays_changed_recalculates_notch_geometry_and_updates_target_display() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DisplaysChanged(vec![external_display()]));

    assert!(!session.machine().geometry().has_hardware_notch);
    assert_eq!(session.machine().geometry().width, 185.0);
    assert_eq!(session.machine().geometry().height, 25.0);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::SetOverlayDisplay {
            display_id: Some(99)
        }]
    );
}
