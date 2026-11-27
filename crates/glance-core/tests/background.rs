//! Background/gate mode rules (#48).
//!
//! The gate and live harnesses must be able to drive every Settings and overlay stage while
//! the user keeps typing in their own app. These tests pin the pure decision: background mode
//! means show-only Settings, no forwarded key request, and no app activation.

use glance_core::background::BackgroundMode;
use glance_core::platform::{OverlayInputMode, PlatformCommand, SettingsTab};
use glance_core::settings::SettingsOpenMode;

#[test]
fn background_mode_forces_show_only_settings_without_key_requests() {
    let background = BackgroundMode::from_signals(false, true);

    assert_eq!(
        background.settings_open_mode(),
        SettingsOpenMode::Background,
        "the gate env must force Settings show() without focus()"
    );
    assert!(
        !background.forwards_command(&PlatformCommand::RequestOverlayKeys),
        "a background gate must never request overlay keys"
    );
    assert!(
        background.forwards_command(&PlatformCommand::ReleaseOverlayKeys),
        "releasing keys is safe and keeps the panel consistent"
    );
    assert!(
        background.forwards_command(&PlatformCommand::SetOverlayInput(OverlayInputMode::Regions)),
        "background mode only suppresses key requests, not the stages themselves"
    );
}

#[test]
fn an_explicit_background_env_and_a_gate_env_both_enable_background_mode() {
    assert!(BackgroundMode::from_signals(true, false).is_enabled());
    assert!(BackgroundMode::from_signals(false, true).is_enabled());
    assert!(BackgroundMode::from_signals(true, true).is_enabled());
    assert!(!BackgroundMode::from_signals(false, false).is_enabled());
}

#[test]
fn foreground_mode_keeps_explicit_shelf_keys_and_focused_settings() {
    let foreground = BackgroundMode::from_signals(false, false);

    assert_eq!(
        foreground.settings_open_mode(),
        SettingsOpenMode::Focused,
        "a normal user open still activates Settings"
    );
    assert!(
        foreground.forwards_command(&PlatformCommand::RequestOverlayKeys),
        "the Shelf keyboard mode still works outside the gate"
    );
}

#[test]
fn background_mode_drops_the_scoped_shelf_paste_shortcut() {
    let background = BackgroundMode::from_signals(false, true);

    assert!(
        !background.forwards_command(&PlatformCommand::SetShelfPasteShortcut { enabled: true }),
        "no gate or live-harness run may grab the user's Cmd+V"
    );
    assert!(
        background.forwards_command(&PlatformCommand::SetShelfPasteShortcut { enabled: false }),
        "releasing the shortcut is safe and must never be suppressed"
    );
}

#[test]
fn background_mode_does_not_change_the_open_settings_tab() {
    // The gate drives Settings through the same command as a user; only the focus policy
    // differs. This guards against a background-only shortcut that skips the Memory stage.
    let command = PlatformCommand::OpenSettings {
        tab: SettingsTab::MemoryAndPerformance,
    };
    assert!(BackgroundMode::from_signals(false, true).forwards_command(&command));
    assert!(BackgroundMode::from_signals(false, false).forwards_command(&command));
}
