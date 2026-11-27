//! General pasteboard bridge for the Shelf's `Cmd+C`/`Cmd+V` paths.
//!
//! Files are written as real `public.file-url` + `public.url` representations, with the bare
//! path as the `public.utf8-plain-text` fallback for text-only targets. That mirrors Rune's
//! drag-out pasteboard exactly, so a copied or dragged Shelf file is a file to Finder, Mail,
//! Notes, or any other file-aware app and only a path to a target that cannot take a file URL.
//! Text remains plain UTF-8. File counts and text bytes are bounded by the Shelf caps, and an
//! over-cap or invalid payload is rejected whole rather than truncated.

#[cfg(target_os = "macos")]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
use glance_core::platform::ShelfClipboardItem;
use glance_core::share::ShareFileSpec;
#[cfg(target_os = "macos")]
use glance_core::shelf::{
    SHELF_MAX_ITEMS, SHELF_TEXT_MAX_BYTES, decode_base64, decode_shelf_text_utf8, shelf_text_fits,
};
#[cfg(target_os = "macos")]
use objc2::ClassType;
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::ProtocolObject;
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString,
    NSPasteboardTypeURL, NSPasteboardWriting,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSString, NSURL};

/// Reads the general pasteboard's plain UTF-8 text, bounded to `SHELF_TEXT_MAX_BYTES`.
#[cfg(target_os = "macos")]
pub fn read_general_text() -> Option<String> {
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

/// Reads real file URLs from the general pasteboard, in pasteboard order and bounded to
/// `SHELF_MAX_ITEMS`.
///
/// `public.file-url` / `public.url` are read as `NSURL` objects first (what Finder and every
/// file-aware app publish). A legacy app that only writes the file-URL string flavor is still
/// accepted. A plain string is deliberately not treated as a file here; text pasting uses
/// [`read_general_text`] only after this returns no files.
#[cfg(target_os = "macos")]
pub fn read_general_file_paths() -> Vec<PathBuf> {
    let pasteboard = NSPasteboard::generalPasteboard();
    let mut paths: Vec<PathBuf> = Vec::new();

    // SAFETY: this runs on the main thread against the live general pasteboard; `NSURL` is an
    // immutable Foundation class and the returned objects are retained for this call.
    let objects = unsafe {
        pasteboard.readObjectsForClasses_options(&NSArray::from_slice(&[NSURL::class()]), None)
    };
    if let Some(objects) = objects {
        for object in objects.to_vec() {
            let Ok(url) = object.downcast::<NSURL>() else {
                continue;
            };
            if !url.isFileURL() {
                continue;
            }
            if let Some(path) = url.path() {
                push_unique_path(&mut paths, PathBuf::from(path.to_string()));
            }
            if paths.len() >= SHELF_MAX_ITEMS {
                break;
            }
        }
    }

    // Some pasteboard producers publish only the file-URL string flavor, without an NSURL
    // object. Accept it as the legacy fallback; never accept a bare path here.
    if paths.is_empty() {
        // SAFETY: both constants are process-wide immutable AppKit statics.
        for data_type in unsafe { [NSPasteboardTypeFileURL, NSPasteboardTypeURL] } {
            let Some(value) = pasteboard.stringForType(data_type) else {
                continue;
            };
            let Some(url) = NSURL::URLWithString(&value) else {
                continue;
            };
            if !url.isFileURL() {
                continue;
            }
            if let Some(path) = url.path() {
                push_unique_path(&mut paths, PathBuf::from(path.to_string()));
            }
            if !paths.is_empty() {
                break;
            }
        }
    }

    paths.truncate(SHELF_MAX_ITEMS);
    paths
}

/// Headless fallback; Glance's production pasteboard path is macOS-only.
#[cfg(not(target_os = "macos"))]
pub fn read_general_file_paths() -> Vec<std::path::PathBuf> {
    Vec::new()
}

/// Appends `path` in pasteboard order, skipping empty and repeated URLs.
#[cfg(target_os = "macos")]
fn push_unique_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if path.as_os_str().is_empty() || paths.contains(&path) {
        return;
    }
    paths.push(path);
}

/// Writes staged files to the general pasteboard as real `public.file-url` + `public.url`
/// representations with the bare path as the plain-text fallback, bounded to
/// `SHELF_MAX_ITEMS`.
///
/// A stale path resolves through its persisted security-scoped bookmark when possible. An item
/// that cannot resolve to an existing file is skipped; if nothing is writable the pasteboard is
/// left untouched and `false` is returned. The originals are only referenced, never moved,
/// copied, or deleted.
#[cfg(target_os = "macos")]
pub fn write_general_files(items: &[ShareFileSpec]) -> bool {
    let mut pasteboard_items: Vec<Retained<NSPasteboardItem>> = Vec::new();
    for spec in items.iter().take(SHELF_MAX_ITEMS) {
        let Some(path) = resolve_copy_path(spec) else {
            continue;
        };
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let Some(url) = NSURL::fileURLWithPath(&ns_path).absoluteString() else {
            continue;
        };
        let item = NSPasteboardItem::new();
        // SAFETY: all three constants are process-wide immutable AppKit statics, and the item
        // and strings are live for the duration of each call.
        unsafe {
            item.setString_forType(&url, NSPasteboardTypeFileURL);
            item.setString_forType(&url, NSPasteboardTypeURL);
            item.setString_forType(&ns_path, NSPasteboardTypeString);
        }
        pasteboard_items.push(item);
    }

    if pasteboard_items.is_empty() {
        return false;
    }

    let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = pasteboard_items
        .into_iter()
        .map(ProtocolObject::from_retained)
        .collect();
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    pasteboard.writeObjects(&NSArray::from_retained_slice(&objects))
}

/// Writes a whole Shelf selection to the general pasteboard in one clear + write: each selected
/// file as a real `public.file-url` + `public.url` item (with its path as the plain-text
/// fallback), and each text snippet as its own `public.utf8-plain-text` item, in selection order.
///
/// Files that no longer resolve are skipped; invalid text is rejected rather than truncated. If
/// nothing is writable the pasteboard is left untouched and `false` is returned. The originals
/// are only referenced, never moved, copied, or deleted.
#[cfg(target_os = "macos")]
pub fn write_general_selection(items: &[ShelfClipboardItem]) -> bool {
    let mut pasteboard_items: Vec<Retained<NSPasteboardItem>> = Vec::new();
    for item in items.iter().take(SHELF_MAX_ITEMS) {
        match item {
            ShelfClipboardItem::File(spec) => {
                let Some(path) = resolve_copy_path(spec) else {
                    continue;
                };
                let ns_path = NSString::from_str(&path.to_string_lossy());
                let Some(url) = NSURL::fileURLWithPath(&ns_path).absoluteString() else {
                    continue;
                };
                let pasteboard_item = NSPasteboardItem::new();
                // SAFETY: all three constants are process-wide immutable AppKit statics, and the
                // item and strings are live for the duration of each call.
                unsafe {
                    pasteboard_item.setString_forType(&url, NSPasteboardTypeFileURL);
                    pasteboard_item.setString_forType(&url, NSPasteboardTypeURL);
                    pasteboard_item.setString_forType(&ns_path, NSPasteboardTypeString);
                }
                pasteboard_items.push(pasteboard_item);
            }
            ShelfClipboardItem::Text(text) => {
                if !shelf_text_fits(text) {
                    continue;
                }
                let pasteboard_item = NSPasteboardItem::new();
                // SAFETY: `NSPasteboardTypeString` is a process-wide immutable AppKit static.
                let wrote = unsafe {
                    pasteboard_item
                        .setString_forType(&NSString::from_str(text), NSPasteboardTypeString)
                };
                if wrote {
                    pasteboard_items.push(pasteboard_item);
                }
            }
        }
    }

    if pasteboard_items.is_empty() {
        return false;
    }

    let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = pasteboard_items
        .into_iter()
        .map(ProtocolObject::from_retained)
        .collect();
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    pasteboard.writeObjects(&NSArray::from_retained_slice(&objects))
}

/// Headless fallback; Glance's production pasteboard path is macOS-only.
#[cfg(not(target_os = "macos"))]
pub fn write_general_selection(_items: &[glance_core::platform::ShelfClipboardItem]) -> bool {
    false
}

/// Resolves a copied file's current path: the live path when it still exists, otherwise the
/// persisted security-scoped bookmark so a moved file still copies to its tracked location.
#[cfg(target_os = "macos")]
fn resolve_copy_path(spec: &ShareFileSpec) -> Option<PathBuf> {
    if !spec.path.as_os_str().is_empty() && spec.path.exists() {
        return Some(spec.path.clone());
    }
    let bookmark = spec.bookmark_b64.as_deref().and_then(decode_base64)?;
    let resolved = crate::shelf::resolve_security_scoped_bookmark(&bookmark).ok()?;
    Some(resolved.path)
}

/// Headless fallback; Glance's production pasteboard path is macOS-only.
#[cfg(not(target_os = "macos"))]
pub fn write_general_files(_items: &[ShareFileSpec]) -> bool {
    false
}
