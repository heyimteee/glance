//! The #84 hover invariant around the native Settings window.
//!
//! Settings is frontmost-modal: while it holds the foreground no hover wake may be armed or
//! start, and every way it stops holding the foreground (close, Esc, toolbar, losing key)
//! restores hover on the very next entry.

use glance_core::display::{DisplayGeometry, Rect};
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

fn session() -> NotchSession<FakePlatform> {
    NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    )
}

fn fire(session: &mut NotchSession<FakePlatform>, kind: TimerKind) {
    if let Some(event) = session.platform_mut().fire_timer(kind) {
        session.dispatch(event);
    }
}

fn traces(session: &NotchSession<FakePlatform>) -> Vec<(&'static str, &'static str, &'static str)> {
    session
        .platform()
        .commands()
        .iter()
        .filter_map(|command| match command {
            PlatformCommand::HoverTrace {
                source,
                decision,
                reason,
            } => Some((*source, *decision, *reason)),
            _ => None,
        })
        .collect()
}

// REG-026: see docs/regressions.md
#[test]
fn every_close_path_leaves_hover_ready_for_the_very_next_entry() {
    for path in ["close", "lost-key", "preview-then-close", "park-then-close"] {
        let mut session = session();
        session.dispatch(PlatformEvent::SettingsOpened);
        match path {
            "preview-then-close" => {
                session.dispatch(PlatformEvent::ToggleNotch);
                session.dispatch(PlatformEvent::ToggleNotch);
            }
            "park-then-close" => session.dispatch(PlatformEvent::ForceDeepDormant),
            _ => {}
        }
        session.dispatch(PlatformEvent::SettingsClosed);
        session.dispatch(PlatformEvent::PointerEnteredNotch);
        fire(&mut session, TimerKind::HoverEnter);
        assert_eq!(
            session.machine().phase(),
            NotchPhase::ExpandedNotch,
            "{path}: the first hover after Settings must open"
        );
    }
}

// REG-027, REG-029: see docs/regressions.md
#[test]
fn settings_open_forces_every_monitor_arm_to_stay_disarmed() {
    // A media pill starting while Settings is open naturally asks for a hover monitor; the
    // one invariant must turn that into an explicit disarm.
    let mut session = session();
    session.dispatch(PlatformEvent::SettingsOpened);
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(!session.platform().passive_edge_monitor_enabled());

    // Deep park is another transition that wants the monitor; Settings still wins.
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(!session.platform().passive_edge_monitor_enabled());
}

// REG-027: see docs/regressions.md
#[test]
fn hover_events_during_settings_never_expand_and_leave_evidence() {
    let mut session = session();
    session.dispatch(PlatformEvent::SettingsOpened);
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    fire(&mut session, TimerKind::SyntheticHoverEnter);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.machine().is_hovered());
    assert!(!session.platform().overlay_visible());

    let traces = traces(&session);
    assert!(
        traces.contains(&("pointer", "suppress", "settings-open")),
        "an entry during Settings must log its reason: {traces:?}"
    );
    assert!(
        traces.contains(&("armed", "suppress", "settings-open")),
        "an armed re-arm during Settings must log its reason: {traces:?}"
    );
    assert!(
        !traces
            .iter()
            .any(|(source, decision, _)| { *source == "pointer" && *decision == "arm" }),
        "no pointer arm may be logged while Settings is open: {traces:?}"
    );
}

#[test]
fn a_dismiss_with_the_pointer_outside_does_not_set_a_fence() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(
        session.machine().phase(),
        NotchPhase::ExpandedNotch,
        "a menu-bar toggle with the cursor away must not fence the next hover"
    );
}

#[test]
fn settings_close_clears_a_preview_fence_and_logs_the_rearm() {
    let mut session = session();
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::ToggleNotch);
    assert!(!session.machine().is_hovered());
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::SettingsClosed);
    let traces = traces(&session);
    assert!(
        traces.contains(&("monitor", "arm", "warm-dormant")),
        "closing Settings must log the monitor arm: {traces:?}"
    );

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    fire(&mut session, TimerKind::SyntheticHoverEnter);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
}

// REG-029: see docs/regressions.md
#[test]
fn settings_rearm_keeps_the_deep_dormant_schedule() {
    let mut session = session();
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::SettingsClosed);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some(),
        "the ordinary quiet schedule resumes after Settings closes"
    );
}
