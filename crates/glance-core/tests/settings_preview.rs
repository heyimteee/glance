//! Closing Settings ends a running Preview (03-F2, spec decision 13).
//!
//! Preview is a temporary reveal whose only record of being temporary is the one-shot
//! `PreviewToggle` deadline. Closing Settings used to cancel that deadline and leave
//! `ExpandedNotch` alive with no collapse deadline at all. These tests pin the behavioural
//! contract: the close collapses through the ordinary path, a real user hold keeps the notch,
//! and the preview's own deadline still behaves exactly as before.

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::drop::DropZone;
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession};
use glance_core::platform::{
    FakePlatform, OverlayInputMode, PlatformCommand, PlatformEvent, TimerKind,
};
use glance_core::settings::preview_progress;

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

// REG-T149-1: see docs/regressions.md
#[test]
fn preview_progress_advances_through_the_animation_instead_of_reporting_complete() {
    // The old QA accessor returned 1.0 whenever a preview was running, so a "the swatch must be
    // moving" assertion could never fail. A real progress value is strictly inside the
    // animation while it runs and only reaches 1.0 at the end.
    assert_eq!(preview_progress(0.0, 0.6), 0.0, "idle is zero");
    let early = preview_progress(0.05, 0.6);
    let later = preview_progress(0.10, 0.6);
    assert!(
        early > 0.0 && early < 1.0,
        "an early sample is inside the animation, got {early}"
    );
    assert!(
        later > early,
        "progress must advance between samples, got {early} -> {later}"
    );
    assert!((preview_progress(0.30, 0.6) - 0.5).abs() < 1e-9);
    assert_eq!(
        preview_progress(0.60, 0.6),
        1.0,
        "the animation ends at one"
    );
    assert_eq!(
        preview_progress(1.20, 0.6),
        1.0,
        "a late sample clamps instead of overshooting"
    );
    assert_eq!(
        preview_progress(0.1, 0.0),
        0.0,
        "no duration means no animation, not a completed one"
    );
}

// REG-193: see docs/regressions.md
#[test]
fn closing_settings_during_preview_runs_the_normal_collapse_path() {
    let mut session = session();
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_some(),
        "the preview must still own a collapse deadline"
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::SettingsClosed);

    assert_eq!(
        session.machine().phase(),
        NotchPhase::WarmDormant,
        "closing Settings must end the preview and collapse the notch"
    );
    assert!(
        !session.platform().overlay_visible(),
        "the expanded overlay must not stay on screen"
    );
    assert_eq!(session.platform().overlay_input(), OverlayInputMode::None);
    let commands = session.platform().commands();
    assert!(
        commands.contains(&PlatformCommand::EnterWarmDormant),
        "the close must collapse through the ordinary effects, got {commands:?}"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_none(),
        "the cancelled preview deadline must not survive the close"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some(),
        "the ordinary quiet schedule resumes after the collapse"
    );

    // Ending the preview must not fence the notch: the very next hover opens it.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    fire(&mut session, TimerKind::HoverEnter);
    assert_eq!(
        session.machine().phase(),
        NotchPhase::ExpandedNotch,
        "a closed preview must leave hover ready for the very next entry"
    );
}

// REG-193: see docs/regressions.md
#[test]
fn closing_settings_during_preview_collapses_to_a_live_pill_instead_of_staying_expanded() {
    let mut session = session();
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    session.dispatch(PlatformEvent::SettingsClosed);

    assert_eq!(
        session.machine().phase(),
        NotchPhase::CompactPill,
        "live activity owns the ordinary collapse destination"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_none()
    );
}

// REG-193: see docs/regressions.md
#[test]
fn hover_takes_over_a_running_preview_and_keeps_the_notch_open() {
    let mut session = session();
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    session.dispatch(PlatformEvent::PointerEnteredNotch);

    assert!(
        session.machine().is_hovered(),
        "the pointer owns the notch after entering"
    );
    assert_eq!(
        session.machine().phase(),
        NotchPhase::ExpandedNotch,
        "a user hover takes the preview over instead of being collapsed by it"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_none(),
        "the hover must cancel the preview deadline"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none(),
        "no collapse may be pending while the pointer is inside"
    );

    // The user's own leave rules still apply, unchanged.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_some(),
        "leaving the notch uses the ordinary collapse grace"
    );
    fire(&mut session, TimerKind::HoverLeave);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

// REG-193: see docs/regressions.md
#[test]
fn a_user_hold_at_settings_close_keeps_the_notch_open() {
    let mut session = session();
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::Shelf),
    });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    session.dispatch(PlatformEvent::SettingsClosed);

    assert_eq!(
        session.machine().phase(),
        NotchPhase::ExpandedNotch,
        "a notch held by an active drop must not be force-collapsed"
    );

    // Ending the hold settles through the ordinary collapse grace.
    session.dispatch(PlatformEvent::DropSessionChanged {
        active: false,
        zone: None,
    });
    fire(&mut session, TimerKind::HoverLeave);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

// REG-193: see docs/regressions.md
#[test]
fn a_preview_that_reaches_its_own_deadline_still_collapses_as_before() {
    let mut session = session();
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    session.platform_mut().clear_commands();

    fire(&mut session, TimerKind::PreviewToggle);

    assert_eq!(
        session.machine().phase(),
        NotchPhase::WarmDormant,
        "the preview deadline keeps its existing collapse behaviour"
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::EnterWarmDormant),
        "the deadline still runs the ordinary collapse effects"
    );
}
