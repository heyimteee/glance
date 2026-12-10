//! #184 follow-up (REG-T184-2, REG-T184-3): keying the overlay panel must
//! not activate a text input context for Rune/winit's `NSTextInputClient`
//! view, or AppKit spawns the per-app `AutoFill (Glance)` helper even
//! though Glance has no text form. The view keeps native first-responder
//! key delivery with a `nil` input context, and the panel window's runtime
//! class is never replaced (rc2 `NSWindow` dealloc crash).

use glance_core::autofill::{
    REQUIRES_CONTENT_TYPE_KEY, overlay_panel_isa_swizzle_allowed,
    overlay_view_accepts_first_responder, overlay_view_provides_input_context,
};

// REG-T184-2: see docs/regressions.md
#[test]
fn overlay_view_provides_no_input_context_so_nothing_activates() {
    assert!(
        !overlay_view_provides_input_context(),
        "the overlay content view must return nil for inputContext so AppKit \
         never creates an NSTextInputContext (IMK/CursorUI/AutoFill spawn) for it"
    );
}

// REG-T184-2: see docs/regressions.md
#[test]
fn overlay_view_keeps_native_first_responder_for_shelf_keys() {
    assert!(
        overlay_view_accepts_first_responder(),
        "the overlay content view must stay first responder so winit keeps \
         native keyDown/keyUp/flagsChanged delivery without custom forwarding"
    );
}

// REG-T184-3: see docs/regressions.md
#[test]
fn overlay_panel_runtime_class_is_never_replaced() {
    assert!(
        !overlay_panel_isa_swizzle_allowed(),
        "a live NSWindow/NSPanel must never have its isa replaced: AppKit \
         KVO-swizzles windows internally and clobbering the isa broke \
         -[NSWindow dealloc] in rc2"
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
