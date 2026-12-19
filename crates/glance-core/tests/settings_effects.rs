//! Seam 2: a Settings edit travels through `SettingsAction::ConfigChanged` into the running
//! notch machine and produces the documented v1.3.0 behaviour. Expected values are the spec
//! defaults/units, not recomputed from the palette or the session.

use std::sync::{Arc, Mutex};

use glance_core::clock::CoreTime;
use glance_core::config::{AppConfig, FullscreenAutoHide};
use glance_core::machine::NotchMachine;
use glance_core::platform::PlatformEvent;
use glance_core::settings::{SettingsAction, SettingsSession};

fn config_after(edit: impl FnOnce(&mut SettingsSession)) -> AppConfig {
    let latest = Arc::new(Mutex::new(None));
    let sink_latest = Arc::clone(&latest);
    let sink: glance_core::settings::SettingsActionSink = Arc::new(move |action| {
        if let SettingsAction::ConfigChanged(config) = action {
            *sink_latest.lock().expect("config lock") = Some(*config);
        }
    });
    let mut session = SettingsSession::new(AppConfig::default()).with_action_sink(sink);
    edit(&mut session);
    latest
        .lock()
        .expect("config lock")
        .take()
        .expect("the edit must dispatch ConfigChanged")
}

#[test]
fn settings_edits_reach_the_notch_machine_with_the_spec_values() {
    let config = config_after(|session| {
        assert!(session.set_hover_delay_ms(450));
        assert!(session.set_deep_dormant_secs(120));
        assert!(session.set_motion_speed_tier(glance_core::motion::MotionSpeedTier::Snappy));
        assert!(session.set_fullscreen_auto_hide(FullscreenAutoHide::Never));
        assert!(session.set_auto_switch_display(false));
        assert!(session.select_display(Some("UUID-STUDIO-27".into())));
    });

    let mut machine = NotchMachine::new(config.notch_config());
    machine.step(
        PlatformEvent::ConfigUpdated(Box::new(config.clone())),
        CoreTime::ZERO,
    );
    let applied = machine.app_config();

    assert_eq!(applied.hover_delay_ms, 450);
    assert_eq!(applied.deep_dormant_secs, 120);
    assert_eq!(applied.fullscreen_auto_hide, FullscreenAutoHide::Never);
    assert!(!applied.auto_switch_display);
    assert_eq!(
        applied.preferred_display_uuid.as_deref(),
        Some("UUID-STUDIO-27")
    );
    assert!((applied.motion_speed.get() - 2.0).abs() < 1e-6);

    // The machine consumes the same values for hover/leave/dormancy.
    assert_eq!(machine.config().hover_delay.as_millis(), 450);
    assert_eq!(machine.config().deep_dormant_timeout.as_secs(), 120);
    // Snappy halves every named motion duration: 0.36 s → 0.18 s.
    assert!((machine.app_config().motion_spec().notch_enter.duration - 0.18).abs() < 1e-6);
}

// REG-066: see docs/regressions.md
#[test]
fn preview_emits_the_real_notch_action_with_the_selected_motion_duration() {
    use std::sync::{Arc, Mutex};
    let actions = Arc::new(Mutex::new(Vec::new()));
    let sink_actions = Arc::clone(&actions);
    let sink: glance_core::settings::SettingsActionSink = Arc::new(move |action| {
        sink_actions.lock().expect("actions").push(action);
    });
    let mut session = SettingsSession::new(AppConfig::default()).with_action_sink(sink);
    session.preview_notch();
    let actions = actions.lock().expect("actions");
    assert!(matches!(
        actions.as_slice(),
        [SettingsAction::PreviewNotch { duration_ms }] if *duration_ms == 600
    ));
}
