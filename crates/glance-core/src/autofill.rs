//! AutoFill policy (#184, REG-T184-2): Glance has no login, payment, contact,
//! or one-time-code form, so macOS must never spawn the per-app
//! `AutoFill (Glance)` XPC helper for it.
//!
//! Two independent layers, neither of which touches key handling itself:
//!
//! - **App default**: [`REQUIRES_CONTENT_TYPE_KEY`] (`true` in `Info.plist`
//!   and mirrored through `NSUserDefaults` at startup by the macOS adapter)
//!   gates heuristic one-time-code AutoFill. On its own it does **not** stop
//!   the helper spawning: production evidence (2026-12-10) shows TextInputUI
//!   connecting to `com.apple.SafariPlatformSupport.Helper` and creating its
//!   one-time-code accelerator the moment a text-input context activates,
//!   with the key already `true`.
//! - **Overlay first responder**: Rune's `Panel::request_keys` makes winit's
//!   content view the panel's first responder and the panel key so Shelf
//!   keyboard input works. That view implements `NSTextInputClient` and
//!   `acceptsFirstResponder == true`, so keying the panel activated an
//!   `NSTextInputContext` (IMK client, CursorUI, AutoFill helper spawn) even
//!   though Glance renders every glyph itself and needs no marked text, IME
//!   composition, or field editor in the notch. The macOS adapter therefore
//!   pins the overlay content view to refuse first responder
//!   ([`overlay_view_accepts_first_responder`] is `false`) and forwards the
//!   panel's key events to the content view instead
//!   ([`overlay_panel_forwards_keys_to_content_view`]), preserving the exact
//!   `keyDown:`/`keyUp:`/`flagsChanged:` delivery winit already had with IME
//!   disallowed. Settings keeps its native first-responder behaviour: its
//!   labels are non-editable and its table/controls are not text-input
//!   clients, so keying Settings never activates a text input context.

/// The documented app-default key gating heuristic one-time-code AutoFill.
pub const REQUIRES_CONTENT_TYPE_KEY: &str = "NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac";

/// Whether the overlay's content view may become first responder. Always
/// `false`: the view is Rune/winit's `NSTextInputClient`, and accepting
/// first responder in a key panel is what spawned `AutoFill (Glance)`.
pub fn overlay_view_accepts_first_responder() -> bool {
    false
}

/// Whether the key overlay panel forwards key events to its content view.
/// Always `true`: it is the only keyboard path once the view refuses first
/// responder, and it reproduces winit's own `keyDown:` handling verbatim
/// (IME is disallowed for Glance windows, so no `interpretKeyEvents:` call
/// is skipped by forwarding instead of first-responder delivery).
pub fn overlay_panel_forwards_keys_to_content_view() -> bool {
    true
}

/// Invariant: Shelf keyboard input stays reachable under the policy above
/// (first-responder delivery or panel forwarding, never neither).
pub fn overlay_keyboard_reachable() -> bool {
    overlay_view_accepts_first_responder() || overlay_panel_forwards_keys_to_content_view()
}
