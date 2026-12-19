//! Display-suspended invariants through Settings open/close (03-F3).
//!
//! When the preferred display is disconnected and auto-switch is off, the notch is
//! `DeepDormant` with its GPU surface released, the passive edge monitor disarmed and zero
//! timers. Opening and closing the Settings window must not leave that tier: closing while
//! still suspended keeps the surface released, must not re-arm the passive monitor and must
//! not prewarm or show the overlay until a display actually reconnects.

use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchPhase, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 1,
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

fn studio_display(display_id: u32) -> DisplayGeometry {
    DisplayGeometry {
        uuid: "STUDIO-DISPLAY-UUID".into(),
        display_id,
        name: Some("Studio Display".into()),
        frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    }
}

fn suspended_config() -> AppConfig {
    AppConfig {
        preferred_display_uuid: Some("STUDIO-DISPLAY-UUID".into()),
        auto_switch_display: false,
        ..AppConfig::default()
    }
}

fn suspended_session() -> NotchSession<FakePlatform> {
    NotchSession::start_with_config(
        suspended_config(),
        FakePlatform::new(vec![macbook_display()]),
    )
}

#[test]
fn settings_open_close_while_display_suspended_keeps_deep_released_and_quiet() {
    let mut session = suspended_session();
    assert!(session.machine().is_display_suspended());
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.machine().is_gpu_released());
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().passive_edge_monitor_enabled());
    assert!(session.platform().pending_timers().is_empty());

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::SettingsOpened);

    assert!(session.machine().settings_open());
    assert!(
        session.machine().is_display_suspended(),
        "opening Settings must not pretend the missing display came back"
    );
    assert_eq!(
        session.machine().phase(),
        NotchPhase::DeepDormant,
        "a suspended notch must stay DeepDormant while Settings is open"
    );
    assert!(
        session.machine().is_gpu_released(),
        "a suspended notch must keep SurfaceState::Released while Settings is open"
    );
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().passive_edge_monitor_enabled());
    assert!(session.platform().pending_timers().is_empty());

    session.dispatch(PlatformEvent::SettingsClosed);

    assert!(!session.machine().settings_open());
    assert!(session.machine().is_display_suspended());
    assert_eq!(
        session.machine().phase(),
        NotchPhase::DeepDormant,
        "closing Settings while suspended must keep DeepDormant"
    );
    assert!(
        session.machine().is_gpu_released(),
        "closing Settings while suspended must keep SurfaceState::Released"
    );
    assert!(session.platform().gpu_parked());
    assert!(
        !session.platform().passive_edge_monitor_enabled(),
        "closing Settings while suspended must not re-arm the passive edge monitor"
    );
    assert!(
        session.platform().pending_timers().is_empty(),
        "closing Settings while suspended must leave zero timers"
    );

    // A pointer / wake / media event while still suspended must not recreate the overlay.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.machine().is_gpu_released());
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().passive_edge_monitor_enabled());
    assert!(
        !session.platform().commands().iter().any(|command| matches!(
            command,
            PlatformCommand::PrewarmOverlay | PlatformCommand::ShowOverlay
        )),
        "nothing may prewarm or show the overlay while display-suspended: {:?}",
        session.platform().commands()
    );

    // Reconnecting the display restores normal hover, including the parked-cursor wake.
    session.dispatch(PlatformEvent::MediaActivityChanged { active: false });
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_display(),
        studio_display(88),
    ]));
    assert!(!session.machine().is_display_suspended());
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(
        session.platform().passive_edge_monitor_enabled(),
        "a display reconnect re-arms the passive edge monitor"
    );

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::SyntheticHoverEnter)
            .is_some(),
        "the parked-cursor wake is live again after reconnect"
    );
    let synthetic = session
        .platform_mut()
        .fire_timer(TimerKind::SyntheticHoverEnter)
        .expect("synthetic entry fires");
    session.dispatch(synthetic);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
    let hover = session
        .platform_mut()
        .fire_timer(TimerKind::HoverEnter)
        .expect("hover delay fires");
    session.dispatch(hover);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(!session.machine().is_gpu_released());
}
