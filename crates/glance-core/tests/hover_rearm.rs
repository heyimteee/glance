use std::time::Duration;

use glance_core::display::{DisplayFullscreenState, DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, SYNTHETIC_HOVER_DEBOUNCE};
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

// REG-133: see docs/regressions.md
#[test]
fn default_edge_hover_delay_is_100_ms() {
    assert_eq!(
        NotchConfig::default().hover_delay,
        Duration::from_millis(100)
    );
    assert_eq!(SYNTHETIC_HOVER_DEBOUNCE, Duration::from_millis(120));
}

// REG-133: see docs/regressions.md
#[test]
fn armed_with_pointer_inside_synthesizes_entry_after_debounce_then_hover_delay_opens() {
    let mut session = session();
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.machine().is_hovered());
    let (synthetic_attempt, synthetic_delay) = session
        .platform()
        .pending_timer(TimerKind::SyntheticHoverEnter)
        .expect("inside re-arm must debounce a synthetic entry");
    assert_eq!(synthetic_delay, SYNTHETIC_HOVER_DEBOUNCE);
    assert_ne!(synthetic_attempt.0, 0);

    let synthetic = session
        .platform_mut()
        .fire_timer(TimerKind::SyntheticHoverEnter)
        .expect("synthetic entry fires");
    session.dispatch(synthetic);
    assert!(
        session.machine().is_hovered(),
        "synthetic entry marks the pointer hovered"
    );
    let (_, hover_delay) = session
        .platform()
        .pending_timer(TimerKind::HoverEnter)
        .expect("synthetic entry starts the normal hover delay");
    assert_eq!(hover_delay, Duration::from_millis(100));

    let hover = session
        .platform_mut()
        .fire_timer(TimerKind::HoverEnter)
        .expect("normal hover delay fires");
    session.dispatch(hover);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
}

#[test]
fn synthetic_entry_is_cancelled_when_the_pointer_leaves_before_the_debounce() {
    let mut session = session();
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_some()
    );

    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none(),
        "leaving must cancel a pending synthetic entry"
    );
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

// REG-T125-2: see docs/regressions.md
#[test]
fn deliberate_escape_dismissal_fences_the_parked_cursor_rearm_but_not_a_real_entry() {
    let mut session = session();
    // The cursor is parked on the notch when the user opens and dismisses it.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.machine().is_hovered());

    // Re-arming with the cursor still parked inside must not synthesize an entry.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none(),
        "a deliberate dismissal fences the synthetic parked-cursor entry"
    );

    // A real entry is an outside -> inside edge (the tracker only emits it on a crossing), so it
    // proves the cursor left where a disabled monitor could not observe it. It releases the
    // fence and opens instead of leaving hover dead until an unrelated later event (03-F1).
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(session.machine().is_hovered());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some(),
        "a genuine entry after the cursor left must open the notch"
    );

    // A leave the tracker does observe releases the fence, and the next entry opens.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(session.machine().is_hovered());
}

// REG-025: see docs/regressions.md
#[test]
fn arming_outside_clears_the_dismissal_fence() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::EscapePressed);

    // The cursor was outside the wake band when the monitor re-armed: nothing to leave.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none()
    );

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session.machine().is_hovered(),
        "an outside re-arm releases the fence so a real entry works"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
}

#[test]
fn a_phase_transition_resets_hovered_so_stale_hover_cannot_suppress_the_next_open() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::from_millis(200),
            ..NotchConfig::default()
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // Hover the pill; the hover timer is armed while the pointer stays inside.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(session.machine().is_hovered());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );

    // Media stops before the timer fires: the transition into WarmDormant must reset hover
    // state so a stale `hovered = true` cannot swallow the next pointer entry.
    session.dispatch(PlatformEvent::MediaActivityChanged { active: false });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.machine().is_hovered());

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(session.machine().is_hovered());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some(),
        "the next open must not be suppressed by stale hover state"
    );
}

#[test]
fn expanding_clears_the_dismissal_fence_and_synthetic_timer() {
    let mut session = session();
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_some()
    );

    // An explicit open wins over the debounce and leaves no synthetic timer behind.
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none()
    );
    assert!(session.platform().commands().iter().any(|c| matches!(
        c,
        PlatformCommand::CancelTimer {
            kind: TimerKind::SyntheticHoverEnter
        }
    )));
}

#[test]
fn fullscreen_policy_can_keep_a_parked_cursor_quiet() {
    // Opt-out policy: auto-hide keeps the notch quiet under a stationary cursor. A real move
    // into the band still opens, because that is a deliberate gesture.
    let mut session = NotchSession::start(
        NotchConfig {
            hover_wake_in_fullscreen: false,
            ..NotchConfig::default()
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        DisplayFullscreenState {
            display_uuid: "MACBOOK-UUID".into(),
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into()],
        },
    ]));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.machine().is_fullscreen_auto_hidden());

    // The monitor arms with the cursor parked where the pill was; auto-hide must keep the
    // notch hidden until the user deliberately moves into the wake band.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none(),
        "fullscreen auto-hide must not synthesize an open under a parked cursor"
    );

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session.machine().is_hovered(),
        "a real move into the band still starts the normal hover open"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
}

#[test]
fn fullscreen_default_still_opens_under_a_parked_cursor() {
    // Shipped policy: full-screen auto-hide hides the automatic pill only. A deliberate hover,
    // including a parked-cursor re-arm, opens the notch.
    let mut session = session();
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        DisplayFullscreenState {
            display_uuid: "MACBOOK-UUID".into(),
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into()],
        },
    ]));
    assert!(session.machine().is_fullscreen_auto_hidden());

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_some(),
        "the default policy synthesizes the parked-cursor hover"
    );
}

// REG-028: see docs/regressions.md
#[test]
fn fullscreen_released_warm_shell_prewarms_on_hover() {
    let mut session = session();
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        DisplayFullscreenState {
            display_uuid: "MACBOOK-UUID".into(),
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into()],
        },
    ]));
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::GpuRelease)
        .expect("the GPU release timer is armed after collapse");
    session.dispatch(fired);
    assert!(session.platform().gpu_parked());
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::PrewarmOverlay),
        "a deliberate hover must warm the released shell in full screen"
    );
}

// REG-024, REG-133: see docs/regressions.md
#[test]
fn one_hundred_hover_cycles_all_open_and_return_to_dormant_without_stale_state() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::from_millis(100),
            leave_delay: Duration::ZERO,
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        },
        FakePlatform::new(vec![macbook_display()]),
    );

    for trial in 0..100 {
        session.dispatch(PlatformEvent::PointerEnteredNotch);
        assert!(session.machine().is_hovered(), "trial {trial}");
        let (_, delay) = session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .unwrap_or_else(|| panic!("trial {trial}: no hover timer"));
        assert_eq!(delay, Duration::from_millis(100));
        let fired = session
            .platform_mut()
            .fire_timer(TimerKind::HoverEnter)
            .expect("hover timer fires");
        session.dispatch(fired);
        assert_eq!(
            session.machine().phase(),
            NotchPhase::ExpandedNotch,
            "trial {trial}"
        );

        session.dispatch(PlatformEvent::PointerLeftNotch);
        assert_eq!(
            session.machine().phase(),
            NotchPhase::WarmDormant,
            "trial {trial}: immediate leave delay must collapse"
        );
        assert!(!session.machine().is_hovered(), "trial {trial}");
        assert!(
            session
                .platform()
                .pending_timer(TimerKind::HoverEnter)
                .is_none(),
            "trial {trial}: no stale hover timer"
        );
    }
}

#[test]
fn force_deep_dormant_does_not_synthesize_under_a_parked_cursor() {
    let mut session = session();
    // Model the cursor already parked in the band when the park is requested.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_none(),
        "an explicit park must stay parked under a stationary cursor"
    );

    // Leaving and re-arming may synthesize again.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_some()
    );
}

// REG-025: see docs/regressions.md
#[test]
fn compact_outside_rearm_cancels_a_pending_hover_reveal() {
    let mut session = session();
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(session.machine().is_hovered());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );

    // A focus re-arm with the cursor outside is a leave in everything but name.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    assert!(!session.machine().is_hovered());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_none(),
        "the stale reveal must be cancelled"
    );
    assert_eq!(
        session.platform().overlay_input(),
        glance_core::platform::OverlayInputMode::None,
        "an outside re-arm restores click-through"
    );
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
}

// REG-T125-2: see docs/regressions.md
#[test]
fn compact_rearm_inside_respects_the_dismissal_fence_until_a_real_leave() {
    let mut session = session();
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    // The user is hovering the pill when they open and dismiss it.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Escape dismisses back into the still-active compact pill.
    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_none(),
        "a parked cursor must not bypass the dismissal fence"
    );
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // A real outside re-arm clears the fence; the next parked-inside re-arm opens normally.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
}
