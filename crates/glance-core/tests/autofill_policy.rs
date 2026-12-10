//! #184 follow-up (REG-T184-2): the overlay panel taking the keys must not
//! turn Rune/winit's `NSTextInputClient` view into a text-input first
//! responder, or AppKit activates an `NSTextInputContext` and TextInputUI
//! spawns the per-app `AutoFill (Glance)` helper even though Glance has no
//! text form. The keyboard path must stay reachable for Shelf keys.

use glance_core::autofill::{
    REQUIRES_CONTENT_TYPE_KEY, overlay_keyboard_reachable,
    overlay_panel_forwards_keys_to_content_view, overlay_view_accepts_first_responder,
};

// REG-T184-2: see docs/regressions.md
#[test]
fn overlay_view_never_becomes_a_text_input_first_responder() {
    assert!(
        !overlay_view_accepts_first_responder(),
        "the overlay content view must refuse first responder so AppKit never \
         activates a text input context (IMK/CursorUI/AutoFill spawn) for it"
    );
}

// REG-T184-2: see docs/regressions.md
#[test]
fn panel_key_forwarding_keeps_shelf_keys_reachable_without_first_responder() {
    assert!(
        overlay_panel_forwards_keys_to_content_view(),
        "with the view refusing first responder, the key panel must forward \
         keyDown/keyUp/flagsChanged to the content view or Shelf keys die"
    );
    assert!(
        overlay_keyboard_reachable(),
        "Shelf keyboard input must remain reachable by construction"
    );
}

// REG-T184-2: see docs/regressions.md
#[test]
fn one_time_code_opt_out_key_is_the_documented_app_default() {
    assert_eq!(
        REQUIRES_CONTENT_TYPE_KEY,
        "NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac"
    );
}
