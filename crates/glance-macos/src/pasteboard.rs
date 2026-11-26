//! General pasteboard bridge for the Shelf's `Cmd+C`/`Cmd+V` text path.
//!
//! Reads and writes plain UTF-8 text through `NSPasteboard` only; file URLs stay with #50 and
//! Quick Look with #51. Both directions are bounded by `SHELF_TEXT_MAX_BYTES`, and an over-cap
//! or non-UTF-8 clipboard is rejected whole rather than truncated.

#[cfg(target_os = "macos")]
use glance_core::shelf::{SHELF_TEXT_MAX_BYTES, decode_shelf_text_utf8, shelf_text_fits};

/// Reads the general pasteboard's plain UTF-8 text, bounded to `SHELF_TEXT_MAX_BYTES`.
#[cfg(target_os = "macos")]
pub fn read_general_text() -> Option<String> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};

    let pasteboard = NSPasteboard::generalPasteboard();
    // SAFETY: `NSPasteboardTypeString` is a static AppKit string constant valid for the
    // lifetime of the process.
    let data = pasteboard.dataForType(unsafe { NSPasteboardTypeString })?;
    // Check the length before copying the bytes out of the AppKit-owned buffer, so an enormous
    // clipboard never becomes a second Rust allocation just to be rejected.
    if data.is_empty() || data.len() > SHELF_TEXT_MAX_BYTES {
        return None;
    }
    decode_shelf_text_utf8(&data.to_vec())
}

/// Headless fallback; Glance's production pasteboard path is macOS-only.
#[cfg(not(target_os = "macos"))]
pub fn read_general_text() -> Option<String> {
    None
}

/// Writes `text` to the general pasteboard as plain UTF-8, rejecting empty/over-cap payloads.
#[cfg(target_os = "macos")]
pub fn write_general_text(text: &str) -> bool {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::NSString;

    if !shelf_text_fits(text) {
        return false;
    }
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: `NSPasteboardTypeString` is a static AppKit string constant valid for the
    // lifetime of the process.
    pasteboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
}

/// Headless fallback; Glance's production pasteboard path is macOS-only.
#[cfg(not(target_os = "macos"))]
pub fn write_general_text(_text: &str) -> bool {
    false
}
