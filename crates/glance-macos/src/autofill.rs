//! AutoFill opt-outs (#184): Glance has no login, payment, contact, or one-time-code form,
//! so macOS must never spawn the per-app `AutoFill (Glance)` XPC helper (~13 MB) for it.
//!
//! Three independent layers, none of which changes what keys *do*:
//!
//! - **App default**: `NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac = true` (Apple's
//!   documented Info.plist key, macOS 26+, default `false`, also written into the bundle
//!   `Info.plist` by `scripts/bundle-macos.sh`). With it set, one-time-code AutoFill
//!   activates only for fields explicitly annotated with the one-time-code content type;
//!   Glance annotates none. [`disable_autofill_for_app`] sets the same key through
//!   `NSUserDefaults` at startup (only when not already true) as the in-code equivalent.
//!   On its own this does *not* stop the helper spawning (REG-T184-2): TextInputUI
//!   connects to the helper and creates its one-time-code accelerator as soon as a text
//!   input context activates, with the key already `true`.
//! - **Overlay input context** (the layer that stops the spawn): Rune's panel takes the
//!   keys for Shelf gestures via `makeFirstResponder:` on winit's content view, which
//!   implements `NSTextInputClient`. [`crate::window::pin_overlay_first_mouse`] therefore
//!   pins that view instance so its `inputContext` returns `nil`: AppKit then never
//!   creates an `NSTextInputContext` for the notch, while the view keeps native
//!   first-responder `keyDown:`/`keyUp:`/`flagsChanged:` delivery. The panel window's
//!   runtime class is never replaced (REG-T184-3: AppKit KVO-swizzles live windows
//!   internally, and rc2's panel-level class replacement broke `-[NSWindow dealloc]`);
//!   the pin is guarded against already-KVO-swizzled views. See
//!   `glance_core::autofill` for the policy.
//! - **Per-field**: every `NSTextField` Glance creates is a non-editable, non-selectable
//!   label with an explicit `nil` content type (see [`disable_autofill_for_text_field`]). No
//!   field can become a text-input/AutoFill target, and the throwaway prewarm fields never
//!   look editable to AppKit heuristics.
//!
//! Deliberately *not* done: removing or disabling Edit-menu items, cut/copy/paste actions,
//! or any key-equivalent behaviour. `Cmd+V` / `Cmd+C` (Shelf), `Cmd+W` / Esc
//! (Settings close), and Tab navigation are routed by Rune/windows and by the Settings
//! window's own guarded `keyDown:`/`performKeyEquivalent:` handlers, none of which depend
//! on a field being editable or on AutoFill menu items existing. Shelf keys reach the
//! notch view through its native first-responder delivery above.

/// The documented app-default key gating heuristic one-time-code AutoFill.
pub use glance_core::autofill::REQUIRES_CONTENT_TYPE_KEY as AUTOFILL_REQUIRES_CONTENT_TYPE_KEY;

#[cfg(target_os = "macos")]
mod imp {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSTextContent, NSTextField};
    use objc2_foundation::{NSString, NSUserDefaults};

    use super::AUTOFILL_REQUIRES_CONTENT_TYPE_KEY;

    /// Sets the app-level AutoFill opt-out once, on the main thread, before any window,
    /// field editor, or Rune surface exists. Idempotent: after the first launch the stored
    /// value already reads `true` and nothing is rewritten.
    pub fn disable_autofill_for_app() {
        let Some(_mtm) = MainThreadMarker::new() else {
            return;
        };
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str(AUTOFILL_REQUIRES_CONTENT_TYPE_KEY);
        if !defaults.boolForKey(&key) {
            defaults.setBool_forKey(true, &key);
        }
    }

    /// Opts one text field out of AutoFill and text editing: not editable, not selectable,
    /// and an explicit `nil` content type (never one-time-code, username, or password).
    ///
    /// Non-editable labels keep their exact rendering and hit-test behaviour; this changes
    /// only whether AppKit may treat the field as a text-input target.
    pub fn disable_autofill_for_text_field(field: &NSTextField) {
        field.setEditable(false);
        field.setSelectable(false);
        field.setContentType(None);
    }
}

#[cfg(target_os = "macos")]
pub use imp::{disable_autofill_for_app, disable_autofill_for_text_field};

#[cfg(not(target_os = "macos"))]
pub fn disable_autofill_for_app() {}
