//! General pasteboard bridge for the Shelf's `Cmd+C`/`Cmd+V` paths.
//!
//! Files are written as real `public.file-url` + `public.url` representations, with the bare
//! path as the `public.utf8-plain-text` fallback for text-only targets. That mirrors Rune's
//! drag-out pasteboard exactly, so a copied or dragged Shelf file is a file to Finder, Mail,
//! Notes, or any other file-aware app and only a path to a target that cannot take a file URL.
//! Text remains plain UTF-8. File counts and text bytes are bounded by the Shelf caps, and an
//! over-cap or invalid payload is rejected whole rather than truncated.

use std::path::PathBuf;

use glance_core::drop_payload::ImageFormat;
#[cfg(target_os = "macos")]
use glance_core::drop_payload::{
    DropPayloadError, MAX_DROP_PAYLOAD_BYTES, looks_like_screenshot, probe_image,
};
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
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardTypeURL, NSPasteboardWriting,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSString, NSURL};

/// The one payload `Cmd+V` takes from a pasteboard, in priority order: real file URLs, then
/// raw image data (PNG preferred, then TIFF), then plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardPayload {
    Files(Vec<PathBuf>),
    Image {
        format: ImageFormat,
        data: Vec<u8>,
        /// Human title for the Shelf ("Screenshot" or "Pasted Image"), never the cache hash.
        display_name: String,
    },
    Text(String),
}

/// Reads a pasteboard in `Cmd+V` priority order and returns the first usable payload.
///
/// File URLs win because a Finder copy is a file, not a snippet. Image data wins over text
/// because a screenshot also publishes a text representation on some systems. A declared image
/// that cannot be read, is malformed, or exceeds the drop limits is a rejection rather than a
/// fallback to text, so an image paste never silently does nothing.
#[cfg(target_os = "macos")]
pub fn read_clipboard_from(
    pasteboard: &NSPasteboard,
) -> Result<Option<ClipboardPayload>, DropPayloadError> {
    let files = read_file_paths_from(pasteboard);
    if !files.is_empty() {
        return Ok(Some(ClipboardPayload::Files(files)));
    }
    let types = declared_types(pasteboard);
    if let Some((format, data)) = read_image_from(pasteboard, &types)? {
        let display_name = if looks_like_screenshot(&types) {
            String::from("Screenshot")
        } else {
            String::from("Pasted Image")
        };
        return Ok(Some(ClipboardPayload::Image {
            format,
            data,
            display_name,
        }));
    }
    if let Some(text) = read_text_from(pasteboard) {
        return Ok(Some(ClipboardPayload::Text(text)));
    }
    Ok(None)
}

/// The pasteboard's declared type names, in pasteboard order.
#[cfg(target_os = "macos")]
fn declared_types(pasteboard: &NSPasteboard) -> Vec<String> {
    pasteboard
        .types()
        .map(|types| types.to_vec().into_iter().map(|t| t.to_string()).collect())
        .unwrap_or_default()
}

/// Reads raw PNG or TIFF image data from `pasteboard`, PNG first.
///
/// The byte length is checked before the AppKit buffer is copied, and the header is probed
/// before the bytes leave the reader, so an oversized or malformed image never reaches the
/// materializer. A declared-but-unreadable image is an error, not a text fallback.
#[cfg(target_os = "macos")]
fn read_image_from(
    pasteboard: &NSPasteboard,
    declared: &[String],
) -> Result<Option<(ImageFormat, Vec<u8>)>, DropPayloadError> {
    // SAFETY: the pasteboard type constants are process-wide immutable AppKit statics.
    let candidates = unsafe {
        [
            (ImageFormat::Png, "public.png", NSPasteboardTypePNG),
            (ImageFormat::Tiff, "public.tiff", NSPasteboardTypeTIFF),
        ]
    };

    let mut first_error: Option<DropPayloadError> = None;
    for (format, declared_name, data_type) in candidates {
        if !declared.iter().any(|name| name == declared_name) {
            continue;
        }
        let Some(data) = pasteboard.dataForType(data_type) else {
            first_error.get_or_insert(DropPayloadError::Inaccessible);
            continue;
        };
        if data.len() > MAX_DROP_PAYLOAD_BYTES {
            first_error.get_or_insert(DropPayloadError::TooLarge {
                limit_bytes: MAX_DROP_PAYLOAD_BYTES,
            });
            continue;
        }
        let bytes = data.to_vec();
        match probe_image(&bytes) {
            Ok(probe) if probe.format == format => return Ok(Some((format, bytes))),
            Ok(_) => {
                first_error.get_or_insert(DropPayloadError::MalformedImage(
                    "unexpected image encoding",
                ));
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }

    match first_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

/// Reads the general pasteboard in `Cmd+V` priority order.
#[cfg(target_os = "macos")]
pub fn read_general_clipboard() -> Result<Option<ClipboardPayload>, DropPayloadError> {
    read_clipboard_from(&NSPasteboard::generalPasteboard())
}

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetLength(the_data: *const std::ffi::c_void) -> isize;
    fn CFDataGetBytePtr(the_data: *const std::ffi::c_void) -> *const u8;
    fn CFRelease(cf: *const std::ffi::c_void);
}

#[cfg(target_os = "macos")]
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithData(
        data: *const std::ffi::c_void,
        options: *const std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn CGImageSourceCreateImageAtIndex(
        source: *mut std::ffi::c_void,
        index: usize,
        options: *const std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn CGImageDestinationCreateWithData(
        data: *mut std::ffi::c_void,
        type_name: *const std::ffi::c_void,
        count: usize,
        options: *const std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn CGImageDestinationAddImage(
        destination: *mut std::ffi::c_void,
        image: *mut std::ffi::c_void,
        properties: *const std::ffi::c_void,
    );
    fn CGImageDestinationFinalize(destination: *mut std::ffi::c_void) -> bool;
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageRelease(image: *mut std::ffi::c_void);
}

/// Normalizes pasted image bytes to PNG for storage, drag-out and export.
///
/// PNG data passes through untouched. TIFF-only clipboards are decoded and re-encoded with
/// ImageIO, which is safe to run on the paste worker thread (never the main thread). The source
/// bytes and the converted PNG both go through the bounded [`probe_image`] limits, so decoding
/// can never exceed the existing image byte/dimension/pixel bounds.
#[cfg(target_os = "macos")]
pub fn image_bytes_as_png(data: Vec<u8>) -> Result<Vec<u8>, DropPayloadError> {
    use std::ffi::c_void;

    use objc2_core_foundation::{CFData, CFMutableData, CFString};

    let probe = probe_image(&data)?;
    if probe.format == ImageFormat::Png {
        return Ok(data);
    }

    let source_data = CFData::from_bytes(&data);
    let source_data_ptr = &*source_data as *const CFData as *const c_void;
    // SAFETY: `source_data_ptr` is a live CFData for the whole call; ImageIO copies/retains it
    // and a null options dictionary is the documented default.
    let source = unsafe { CGImageSourceCreateWithData(source_data_ptr, std::ptr::null()) };
    if source.is_null() {
        return Err(DropPayloadError::MalformedImage("unreadable image"));
    }
    // SAFETY: `source` is a live CGImageSource for the whole call.
    let image = unsafe { CGImageSourceCreateImageAtIndex(source, 0, std::ptr::null()) };
    // SAFETY: `source` was returned +1 by `CGImageSourceCreateWithData` and is no longer used.
    unsafe { CFRelease(source as *const c_void) };
    if image.is_null() {
        return Err(DropPayloadError::MalformedImage("unreadable image"));
    }

    let Some(output) = CFMutableData::new(None, data.len() as isize) else {
        // SAFETY: `image` was returned +1 by ImageIO and is no longer used.
        unsafe { CGImageRelease(image) };
        return Err(DropPayloadError::MalformedImage("image conversion failed"));
    };
    let png_type = CFString::from_static_str("public.png");
    let output_ptr = &*output as *const CFMutableData as *mut c_void;
    // SAFETY: `output_ptr` is a live mutable CFData and `png_type` a live CFString; ImageIO
    // type names are CFStringRefs and the destination retains the data.
    let destination = unsafe {
        CGImageDestinationCreateWithData(
            output_ptr,
            &*png_type as *const CFString as *const c_void,
            1,
            std::ptr::null(),
        )
    };
    if destination.is_null() {
        // SAFETY: `image` was returned +1 by ImageIO and is no longer used.
        unsafe { CGImageRelease(image) };
        return Err(DropPayloadError::MalformedImage("image conversion failed"));
    }
    // SAFETY: both handles are live for the whole call; a null properties dictionary uses the
    // encoder's defaults.
    unsafe { CGImageDestinationAddImage(destination, image, std::ptr::null()) };
    // SAFETY: `destination` is a live CGImageDestination returned +1 by ImageIO.
    let finalized = unsafe { CGImageDestinationFinalize(destination) };
    // SAFETY: both handles were returned +1 by ImageIO and are no longer used.
    unsafe {
        CFRelease(destination as *const c_void);
        CGImageRelease(image);
    }
    if !finalized {
        return Err(DropPayloadError::MalformedImage("image conversion failed"));
    }

    // SAFETY: `output` is a live CFMutableData; the byte pointer stays valid while `output`
    // is alive and the slice is copied before it drops.
    let length = unsafe { CFDataGetLength(output_ptr as *const c_void) };
    // SAFETY: same live CFData; a non-empty finalized destination has valid bytes.
    let bytes = unsafe { CFDataGetBytePtr(output_ptr as *const c_void) };
    if length <= 0 || bytes.is_null() {
        return Err(DropPayloadError::MalformedImage("image conversion failed"));
    }
    // SAFETY: `bytes` points at `length` bytes owned by the live `output` CFData.
    let png = unsafe { std::slice::from_raw_parts(bytes, length as usize) }.to_vec();

    // Re-validate the encoder output with the same bounded probe; the conversion must preserve
    // the source dimensions and stay inside the byte/dimension/pixel budgets.
    let converted = probe_image(&png)?;
    if converted.format != ImageFormat::Png
        || converted.width != probe.width
        || converted.height != probe.height
    {
        return Err(DropPayloadError::MalformedImage(
            "image conversion changed the image",
        ));
    }
    Ok(png)
}

/// Headless fallback; Glance's production pasteboard path is macOS-only.
#[cfg(not(target_os = "macos"))]
pub fn read_general_clipboard() -> Result<Option<ClipboardPayload>, DropPayloadError> {
    Ok(None)
}

/// Reads the general pasteboard's plain UTF-8 text, bounded to `SHELF_TEXT_MAX_BYTES`.
#[cfg(target_os = "macos")]
pub fn read_general_text() -> Option<String> {
    read_text_from(&NSPasteboard::generalPasteboard())
}

/// Reads `pasteboard`'s plain UTF-8 text, bounded to `SHELF_TEXT_MAX_BYTES`.
#[cfg(target_os = "macos")]
fn read_text_from(pasteboard: &NSPasteboard) -> Option<String> {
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

/// Reads a private (unique-name) pasteboard written with `text`.
///
/// The live E2E harness uses this so it exercises the real pasteboard reader without ever
/// touching, replacing or restoring the user's general pasteboard.
#[cfg(target_os = "macos")]
pub fn read_private_pasteboard_text(
    text: &str,
) -> Result<Option<ClipboardPayload>, DropPayloadError> {
    if !shelf_text_fits(text) {
        return Ok(None);
    }
    let pasteboard = NSPasteboard::pasteboardWithUniqueName();
    pasteboard.clearContents();
    let _ = pasteboard.setString_forType(
        &NSString::from_str(text),
        // SAFETY: static AppKit string constant.
        unsafe { NSPasteboardTypeString },
    );
    read_clipboard_from(&pasteboard)
}

/// Reads a private (unique-name) pasteboard written with file URLs.
#[cfg(target_os = "macos")]
pub fn read_private_pasteboard_files(
    paths: &[std::path::PathBuf],
) -> Result<Option<ClipboardPayload>, DropPayloadError> {
    let mut pasteboard_items: Vec<Retained<NSPasteboardItem>> = Vec::new();
    for path in paths.iter().take(SHELF_MAX_ITEMS) {
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let Some(url) = NSURL::fileURLWithPath(&ns_path).absoluteString() else {
            continue;
        };
        let item = NSPasteboardItem::new();
        // SAFETY: static AppKit string constants and live strings for each call.
        unsafe {
            item.setString_forType(&url, NSPasteboardTypeFileURL);
            item.setString_forType(&url, NSPasteboardTypeURL);
            item.setString_forType(&ns_path, NSPasteboardTypeString);
        }
        pasteboard_items.push(item);
    }
    if pasteboard_items.is_empty() {
        return Ok(None);
    }
    let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = pasteboard_items
        .into_iter()
        .map(ProtocolObject::from_retained)
        .collect();
    let pasteboard = NSPasteboard::pasteboardWithUniqueName();
    pasteboard.clearContents();
    pasteboard.writeObjects(&NSArray::from_retained_slice(&objects));
    read_clipboard_from(&pasteboard)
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
    read_file_paths_from(&NSPasteboard::generalPasteboard())
}

/// Reads real file URLs from `pasteboard`.
#[cfg(target_os = "macos")]
fn read_file_paths_from(pasteboard: &NSPasteboard) -> Vec<PathBuf> {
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
