use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::config::{AppConfig, ConfigLoadStatus, ConfigStore};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchPhase, NotchSession};
use glance_core::platform::{
    FakePlatform, PlatformBridge, PlatformCommand, PlatformEvent, SettingsTab, TimerKind,
    TrayAction,
};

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

#[test]
fn tray_toggle_glance_expands_and_collapses_and_cancels_pending_timers() {
    let mut session = NotchSession::start_with_config(
        AppConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    // Pending hover timer gets cancelled cleanly when toggling from the menu bar.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::TrayAction(TrayAction::ToggleGlance));
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(session.platform().pending_timers().is_empty());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::CancelTimer {
                kind: TimerKind::HoverEnter
            })
    );
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "opening the notch from the tray is mouse-only: the frontmost app keeps the keys"
    );

    // Toggling again collapses cleanly into WarmDormant and arms only DeepDormant.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TrayAction(TrayAction::ToggleGlance));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_none()
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none()
    );
    assert_eq!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .map(|(_, d)| d),
        Some(Duration::from_secs(60))
    );

    // Toggling from DeepDormant also wakes and unparks cleanly into ExpandedNotch.
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("enter deep dormant");
    session.dispatch(deep);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TrayAction(TrayAction::ToggleGlance));
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ShowOverlay)
    );
}

#[test]
fn tray_settings_and_memory_monitor_dispatch_target_settings_tabs() {
    let mut session = NotchSession::start_with_config(
        AppConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::TrayAction(TrayAction::OpenSettings));
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::OpenSettings {
            tab: SettingsTab::General,
        }]
    );
    assert_eq!(
        session.platform().last_opened_settings_tab(),
        Some(SettingsTab::General)
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TrayAction(TrayAction::OpenMemoryMonitor));
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::OpenSettings {
            tab: SettingsTab::MemoryAndPerformance,
        }]
    );
    assert_eq!(
        session.platform().last_opened_settings_tab(),
        Some(SettingsTab::MemoryAndPerformance)
    );
}

#[test]
fn tray_toggle_exclude_from_capture_updates_live_overlay_and_persists_config() {
    let mut session = NotchSession::start_with_config(
        AppConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    assert!(!session.machine().app_config().exclude_from_capture);
    assert!(!session.platform().exclude_from_capture());
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::TrayAction(
        TrayAction::ToggleExcludeFromCapture,
    ));
    assert!(session.machine().app_config().exclude_from_capture);
    assert!(session.platform().exclude_from_capture());
    assert_eq!(
        session.platform().commands(),
        &[
            PlatformCommand::SetExcludeFromCapture { excluded: true },
            PlatformCommand::SaveConfig(Box::new(AppConfig {
                exclude_from_capture: true,
                ..AppConfig::default()
            })),
        ]
    );

    // Toggling a second time disables capture exclusion and persists again.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TrayAction(
        TrayAction::ToggleExcludeFromCapture,
    ));
    assert!(!session.machine().app_config().exclude_from_capture);
    assert!(!session.platform().exclude_from_capture());
    assert_eq!(
        session.platform().commands(),
        &[
            PlatformCommand::SetExcludeFromCapture { excluded: false },
            PlatformCommand::SaveConfig(Box::default()),
        ]
    );
}

#[test]
fn tray_quit_cancels_in_flight_timers_and_requests_clean_exit() {
    let mut session = NotchSession::start_with_config(
        AppConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::TrayAction(TrayAction::Quit));
    assert!(session.platform().quit_requested());
    assert!(session.platform().pending_timers().is_empty());
    assert_eq!(
        session.platform().commands(),
        &[
            PlatformCommand::CancelTimer {
                kind: TimerKind::HoverEnter
            },
            PlatformCommand::QuitApp,
        ]
    );
}

#[test]
fn config_update_toggles_menu_bar_icon_capture_exclusion_and_hover_delay_dynamically() {
    let initial = AppConfig {
        exclude_from_capture: true,
        show_menu_bar_icon: false,
        hover_delay_ms: 250,
        ..AppConfig::default()
    };
    let mut session = NotchSession::start_with_config(
        initial.clone(),
        FakePlatform::new(vec![macbook_display()]),
    );

    // Startup syncs both capture exclusion and initial menu bar icon visibility.
    assert!(session.platform().exclude_from_capture());
    assert!(!session.platform().menu_bar_icon_visible());
    session.platform_mut().clear_commands();

    // Re-applying identical config is a complete no-op (zero disk writes, zero OS commands).
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(initial.clone())));
    assert!(session.platform().commands().is_empty());

    // Dynamically show menu bar icon, disable capture exclusion, and lower hover delay.
    let updated = AppConfig {
        show_menu_bar_icon: true,
        exclude_from_capture: false,
        hover_delay_ms: 125,
        ..initial
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(updated.clone())));

    assert!(session.platform().menu_bar_icon_visible());
    assert!(!session.platform().exclude_from_capture());
    assert_eq!(
        session.platform().commands(),
        &[
            PlatformCommand::SetExcludeFromCapture { excluded: false },
            PlatformCommand::SetMenuBarIconVisible { visible: true },
            PlatformCommand::SaveConfig(Box::new(updated)),
        ]
    );

    // New hover delay applies immediately without restarting.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    let (_, delay) = session
        .platform()
        .pending_timer(TimerKind::HoverEnter)
        .expect("hover timer scheduled");
    assert_eq!(delay, Duration::from_millis(125));
}

#[test]
fn preferences_persisted_through_platform_bridge_survive_simulated_restart() {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    struct PersistingFakePlatform {
        inner: FakePlatform,
        store: ConfigStore,
    }

    impl PlatformBridge for PersistingFakePlatform {
        fn displays(&self) -> Vec<DisplayGeometry> {
            self.inner.displays()
        }

        fn execute(&mut self, command: PlatformCommand) {
            if let PlatformCommand::SaveConfig(cfg) = &command {
                self.store.save(cfg).expect("persist config atomically");
            }
            self.inner.execute(command);
        }
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "glance-restart-test-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed),
    ));
    let config_path: PathBuf = tmp_dir.join("config.toml");
    let store = ConfigStore::new(&config_path);

    // Session 1: first launch loads defaults, toggles capture exclusion & hides menu bar icon.
    let first_load = store.load_or_default();
    assert_eq!(first_load.status, ConfigLoadStatus::Missing);
    let mut first_session = NotchSession::start_with_config(
        first_load.config,
        PersistingFakePlatform {
            inner: FakePlatform::new(vec![macbook_display()]),
            store: store.clone(),
        },
    );
    first_session.dispatch(PlatformEvent::TrayAction(
        TrayAction::ToggleExcludeFromCapture,
    ));
    let mut updated = first_session.machine().app_config().clone();
    updated.show_menu_bar_icon = false;
    updated.deep_dormant_secs = 90;
    first_session.dispatch(PlatformEvent::ConfigUpdated(Box::new(updated)));
    drop(first_session);

    // Session 2: simulated restart reloads saved config and applies all preferences immediately.
    let second_load = store.load_or_default();
    assert_eq!(second_load.status, ConfigLoadStatus::Loaded);
    let second_session = NotchSession::start_with_config(
        second_load.config,
        FakePlatform::new(vec![macbook_display()]),
    );
    assert!(second_session.machine().app_config().exclude_from_capture);
    assert!(!second_session.machine().app_config().show_menu_bar_icon);
    assert_eq!(second_session.machine().app_config().deep_dormant_secs, 90);
    assert!(second_session.platform().exclude_from_capture());
    assert!(!second_session.platform().menu_bar_icon_visible());

    if let Err(err) = fs::remove_dir_all(&tmp_dir) {
        eprintln!("temp dir cleanup {}: {err}", tmp_dir.display());
    }
}

#[test]
fn config_update_dynamically_reschedules_deep_dormant_timeout_and_zero_parks_immediately() {
    let mut session = NotchSession::start_with_config(
        AppConfig {
            deep_dormant_secs: 60,
            ..AppConfig::default()
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    let (old_attempt, old_delay) = session
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("initial 60s deep-dormant timer");
    assert_eq!(old_delay, Duration::from_secs(60));
    session.platform_mut().clear_commands();

    let shorter = AppConfig {
        deep_dormant_secs: 15,
        ..AppConfig::default()
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(shorter.clone())));

    let (new_attempt, new_delay) = session
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("rescheduled 15s deep-dormant timer");
    assert_ne!(old_attempt, new_attempt);
    assert_eq!(new_delay, Duration::from_secs(15));
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SaveConfig(Box::new(shorter.clone())))
    );

    // Updating deep_dormant_secs to 0 immediately parks GPU surface and persists config.
    let immediate = AppConfig {
        deep_dormant_secs: 0,
        ..shorter
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(immediate)));
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert!(session.platform().pending_timers().is_empty());
}
