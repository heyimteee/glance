//! The one focus rule for the Settings panel (#155).
//!
//! Settings is a non-activating `NSPanel`: AppKit lets it become key while Glance stays
//! inactive, and the WindowServer then gives it the user's keystrokes. The shipped contract
//! (ADR 0003, #97) is that Settings never takes focus from the app the user is using. These
//! tests pin the single decision the macOS adapter must ask instead of keying the panel
//! unconditionally.

use glance_core::settings::{SettingsKeyTrigger, SettingsOpenMode, settings_may_take_keys};

// REG-T155-1: see docs/regressions.md
#[test]
fn a_focused_settings_open_takes_the_keyboard_only_when_glance_is_active() {
    assert!(
        settings_may_take_keys(
            SettingsOpenMode::Focused,
            SettingsKeyTrigger::Open,
            true,
            false
        ),
        "a user open while Glance is already active keeps the delivered key-on-open behaviour"
    );
    assert!(
        !settings_may_take_keys(
            SettingsOpenMode::Focused,
            SettingsKeyTrigger::Open,
            false,
            false
        ),
        "a non-activating panel must not take the keyboard from the user's app on open"
    );
}

// REG-T155-1: see docs/regressions.md
#[test]
fn a_click_in_settings_may_take_the_keyboard_but_a_background_open_never_does() {
    for glance_active in [true, false] {
        assert!(
            settings_may_take_keys(
                SettingsOpenMode::Focused,
                SettingsKeyTrigger::Click,
                glance_active,
                false
            ),
            "the user clicking into Settings is the moment it may become key"
        );
        assert!(
            !settings_may_take_keys(
                SettingsOpenMode::Background,
                SettingsKeyTrigger::Open,
                glance_active,
                false
            ),
            "a gate/live open is show-only even when the test app is active"
        );
        assert!(
            !settings_may_take_keys(
                SettingsOpenMode::Background,
                SettingsKeyTrigger::Click,
                glance_active,
                false
            ),
            "a synthetic gate click must not key a background Settings window"
        );
    }
}

// REG-T155-1: see docs/regressions.md
#[test]
fn a_harness_activation_may_key_a_focused_open_but_never_a_background_one() {
    // The release harness starts the app with GLANCE_SETTINGS_ACTIVATION_DEBUG=immediate and
    // activates the test process itself; Glance is still "inactive" for a moment after that.
    for trigger in [SettingsKeyTrigger::Open, SettingsKeyTrigger::Click] {
        assert!(
            settings_may_take_keys(SettingsOpenMode::Focused, trigger, false, true),
            "the explicit harness activation may key the focused panel it just activated"
        );
        assert!(
            !settings_may_take_keys(SettingsOpenMode::Background, trigger, false, true),
            "a background/gate open stays show-only even in a debug activation build"
        );
    }
}
