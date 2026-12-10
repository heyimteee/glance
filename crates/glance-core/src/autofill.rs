//! AutoFill policy (#184, REG-T184-2, REG-T184-3): Glance has no login, payment, contact,
//! or one-time-code form, so macOS must never spawn the per-app
//! `AutoFill (Glance)` XPC helper for it.
//!
//! Three independent layers, none of which touches key handling itself:
//!
//! - **App default**: [`REQUIRES_CONTENT_TYPE_KEY`] (`true` in `Info.plist`
//!   and mirrored through `NSUserDefaults` at startup by the macOS adapter)
//!   gates heuristic one-time-code AutoFill. On its own it does **not** stop
//!   the helper spawning: production evidence (2026-12-10) shows TextInputUI
//!   connecting to `com.apple.SafariPlatformSupport.Helper` and creating its
//!   one-time-code accelerator the moment a text input context activates,
//!   with the key already `true`.
//! - **Overlay input context**: Rune's `Panel::request_keys` makes winit's
//!   content view the panel's first responder and the panel key so Shelf
//!   keyboard input works. That view implements `NSTextInputClient`, so
//!   keying the panel used to activate an `NSTextInputContext` (IMK client,
//!   CursorUI, AutoFill helper spawn) even though Glance renders every glyph
//!   itself and needs no marked text, IME composition, or field editor in
//!   the notch. The macOS adapter therefore pins the overlay content view's
//!   `inputContext` to `nil`
//!   ([`overlay_view_provides_input_context`] is `false`): per AppKit's
//!   contract, a view whose `inputContext` is `nil` never gets an
//!   `NSTextInputContext`, so nothing activates and no helper spawns. The
//!   view otherwise stays a normal first responder
//!   ([`overlay_view_accepts_first_responder`] is `true`), so winit keeps
//!   its native `keyDown:`/`keyUp:`/`flagsChanged:` delivery and Glance
//!   needs no custom key forwarding. Settings keeps its native
//!   first-responder behaviour: its labels are non-editable and its
//!   table/controls are not text-input clients, so keying Settings never
//!   activates a text input context.
//! - **Panel isa immutability**: the overlay panel (`NSWindow`/`NSPanel`)
//!   must never have its runtime class replaced
//!   ([`overlay_panel_isa_swizzle_allowed`] is `false`). AppKit internally
//!   KVO-swizzles live windows (for `_windowLayerContext`) to a
//!   `NSKVONotifying_*` subclass and hides that from `-class`; clobbering
//!   the isa of a live panel broke `-[NSWindow dealloc]` in rc2
//!   (`NSRangeException` removing the `_windowLayerContext` observer,
//!   `Glance-2026-12-10-*.ips`). The adapter applies its runtime subclass
//!   only to the content view instance, never to the panel.

/// The documented app-default key gating heuristic one-time-code AutoFill.
pub const REQUIRES_CONTENT_TYPE_KEY: &str = "NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac";

/// Whether the overlay's content view provides an input context. Always
/// `false`: the pinned view overrides `inputContext` to return `nil`, so
/// AppKit never creates an `NSTextInputContext` for it and TextInputUI
/// never spawns the `AutoFill (Glance)` helper.
pub fn overlay_view_provides_input_context() -> bool {
    false
}

/// Whether the overlay's content view may become first responder. Always
/// `true`: the view keeps winit's native first-responder keyboard delivery.
/// The AutoFill spawn is prevented by the `nil` input context above, not by
/// refusing first responder — Glance has no IME/text editing in the notch,
/// and refusing first responder forced a custom panel key-forwarding path
/// that required the forbidden panel isa swizzle (see
/// [`overlay_panel_isa_swizzle_allowed`]).
pub fn overlay_view_accepts_first_responder() -> bool {
    true
}

/// Whether the overlay panel's runtime class (`isa`) may be replaced at
/// runtime. Always `false`: AppKit KVO-swizzles live `NSWindow`s, and
/// replacing a live panel's isa breaks `-[NSWindow dealloc]` (rc2 crash).
/// Runtime subclassing is scoped to the content view instance only.
pub fn overlay_panel_isa_swizzle_allowed() -> bool {
    false
}
