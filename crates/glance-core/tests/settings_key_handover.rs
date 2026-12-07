//! Page first, then keyboard (#155).
//!
//! A non-key Settings panel must deliver the click and let its page change happen before the
//! key transition starts. The key transition is a WindowServer round-trip, so doing it inside
//! AppKit's mouse-down funnel puts its whole cost in front of the click's first frame. These
//! tests pin the one pure state machine the macOS adapter drives:
//!
//! `Waiting -> ClickInFlight -> HandoverDue -> Key`
//!
//! with the handover emitted only once, only after the click has ended AND its frame has been
//! committed. `settings_may_take_keys` remains the only permission rule; the machine receives
//! its answer and never re-derives it.

use glance_core::settings::{
    SettingsKeyAction, SettingsKeyHandover, SettingsKeyPhase, SettingsKeyTrigger, SettingsOpenMode,
    SettingsPanelLevel, settings_level_change_needed, settings_may_take_keys, settings_panel_level,
};

// REG-T155-2: see docs/regressions.md
#[test]
fn a_click_on_a_non_key_panel_hands_over_once_after_the_click_and_its_frame() {
    let mut gate = SettingsKeyHandover::new();
    assert_eq!(gate.phase(), SettingsKeyPhase::Waiting);

    let allowed =
        settings_may_take_keys(SettingsOpenMode::Focused, SettingsKeyTrigger::Click, false);
    assert_eq!(gate.on_click_began(allowed), SettingsKeyAction::None);
    assert_eq!(gate.phase(), SettingsKeyPhase::ClickInFlight);

    // The page change has happened; the panel is still not key and no handover is due yet.
    assert_eq!(gate.on_frame_committed(), SettingsKeyAction::None);
    assert_eq!(gate.phase(), SettingsKeyPhase::ClickInFlight);

    assert_eq!(gate.on_click_ended(), SettingsKeyAction::RequestKey);
    assert_eq!(gate.phase(), SettingsKeyPhase::Key);

    // Becoming key does not redo the handover, and a repeated commit cannot ask twice.
    gate.on_keyed();
    assert_eq!(gate.on_frame_committed(), SettingsKeyAction::None);
    assert_eq!(gate.on_click_ended(), SettingsKeyAction::None);
}

// REG-T155-2: see docs/regressions.md
#[test]
fn a_frame_that_settles_before_the_click_ends_still_hands_over_on_the_click_end() {
    let mut gate = SettingsKeyHandover::new();
    gate.on_click_began(true);
    assert_eq!(gate.on_frame_committed(), SettingsKeyAction::None);
    assert_eq!(gate.on_click_ended(), SettingsKeyAction::RequestKey);
    assert_eq!(gate.phase(), SettingsKeyPhase::Key);
}

// REG-T155-2: see docs/regressions.md
#[test]
fn a_background_or_refused_click_never_hands_the_keyboard_over() {
    let refused = settings_may_take_keys(
        SettingsOpenMode::Background,
        SettingsKeyTrigger::Click,
        true,
    );
    let mut gate = SettingsKeyHandover::new();
    assert_eq!(gate.on_click_began(refused), SettingsKeyAction::None);
    assert_eq!(gate.phase(), SettingsKeyPhase::Waiting);
    assert_eq!(gate.on_frame_committed(), SettingsKeyAction::None);
    assert_eq!(gate.on_click_ended(), SettingsKeyAction::None);
    assert_eq!(gate.phase(), SettingsKeyPhase::Waiting);
}

// REG-T155-3: see docs/regressions.md
#[test]
fn closing_resigning_or_a_new_open_cancels_a_pending_handover() {
    for cancel in ["close", "resign", "reopen"] {
        let mut gate = SettingsKeyHandover::new();
        gate.on_click_began(true);
        gate.on_click_ended();
        assert_eq!(gate.phase(), SettingsKeyPhase::HandoverDue);
        match cancel {
            "close" => gate.cancel(),
            "resign" => gate.on_resigned(),
            _ => gate.reset_for_open(),
        }
        assert_eq!(gate.phase(), SettingsKeyPhase::Waiting, "{cancel}");
        assert_eq!(
            gate.on_frame_committed(),
            SettingsKeyAction::None,
            "{cancel}"
        );
    }
}

// REG-T155-2: see docs/regressions.md
#[test]
fn two_quick_clicks_share_one_handover_and_a_key_panel_never_re_arms() {
    let mut gate = SettingsKeyHandover::new();
    gate.on_click_began(true);
    // The second mouse-down of a double click arrives before the first frame commits.
    assert_eq!(gate.on_click_began(true), SettingsKeyAction::None);
    assert_eq!(gate.phase(), SettingsKeyPhase::ClickInFlight);
    gate.on_click_ended();
    assert_eq!(gate.on_frame_committed(), SettingsKeyAction::RequestKey);
    assert_eq!(gate.phase(), SettingsKeyPhase::Key);

    // Already key: a further click is an ordinary click and cannot request a second handover.
    assert_eq!(gate.on_click_began(true), SettingsKeyAction::None);
    assert_eq!(gate.on_click_ended(), SettingsKeyAction::None);
    assert_eq!(gate.on_frame_committed(), SettingsKeyAction::None);
    assert_eq!(gate.phase(), SettingsKeyPhase::Key);
}

// REG-T155-3: see docs/regressions.md
#[test]
fn an_unchanged_panel_level_does_not_need_a_window_server_call() {
    // The shipped panel is created floating and is already floating when the click handover
    // keys it. Asking for the same level again is a real `setLevel:` round-trip (~1 ms measured
    // in the hidden trace) with no effect.
    assert!(!settings_level_change_needed(3, 3));
    assert!(!settings_level_change_needed(0, 0));
    assert!(settings_level_change_needed(0, 3), "normal -> floating");
    assert!(settings_level_change_needed(3, 0), "floating -> normal");
}

// REG-T155-4: see docs/regressions.md
#[test]
fn a_non_key_panel_is_a_normal_window_and_only_a_keyed_one_floats() {
    assert_eq!(
        settings_panel_level(false, false),
        SettingsPanelLevel::Normal
    );
    assert_eq!(
        settings_panel_level(true, false),
        SettingsPanelLevel::Floating
    );
    // The harness calibration is unchanged in every state.
    assert_eq!(
        settings_panel_level(false, true),
        SettingsPanelLevel::FloatingAbove
    );
    assert_eq!(
        settings_panel_level(true, true),
        SettingsPanelLevel::FloatingAbove
    );
}
