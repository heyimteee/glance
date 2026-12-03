//! Live macOS proof for the Shelf's general-pasteboard paths (`Cmd+C`/`Cmd+V`).
//!
//! The test snapshots and restores the user's real general pasteboard (items, types and data via
//! an RAII guard), then exercises the exact helpers the app command sink calls:
//! - plain UTF-8 write/read round-trip through `NSPasteboardTypeString`;
//! - the 64 KiB cap accepts exactly the cap and rejects over-cap/empty writes whole;
//! - over-cap, empty, and invalid-UTF-8 pasteboard data is refused by the reader;
//! - real file copies write `public.file-url` + `public.url` (plus the path as
//!   `public.utf8-plain-text` fallback), read back as file URLs, and never touch the source;
//! - multiple files keep order, the 16-item bound holds, stale paths resolve through their
//!   security-scoped bookmark, and an invalid copy leaves the clipboard untouched;
//! - real PNG/TIFF clipboard images are read in Cmd+V order (files → PNG → TIFF → text),
//!   materialized into a content-addressed cache, staged once with a thumbnail, and refused
//!   with the Shelf badge when invalid or oversized;
//! - the process/frontmost application and cursor are sampled before and after and must be
//!   unchanged (the pasteboard path never activates or warps).
//!
//! Image cases use a private unique pasteboard so the user's clipboard is not overwritten
//! repeatedly; the general-pasteboard entry point is exercised once behind the restore guard.
//! `harness = false`, main thread, no Glance window is created. The snapshot restore runs on
//! unwind too, so a failed assertion does not leave the user's clipboard replaced.

// REG-042, REG-043, REG-107: see docs/regressions.md
#[cfg(target_os = "macos")]
fn main() {
    use std::path::Path;
    use std::time::Duration;

    use glance_core::display::{DisplayGeometry, Rect};
    use glance_core::drop::DropZone;
    use glance_core::drop_payload::{
        DropCache, DropCacheLimits, DropCacheRetention, DropPayloadError, ImageFormat,
    };
    use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
    use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, ShelfClipboardItem};
    use glance_core::share::ShareFileSpec;
    use glance_core::shelf::{
        SHELF_MAX_ITEMS, SHELF_TEXT_MAX_BYTES, ThumbnailImage, encode_base64,
    };
    use glance_macos::pasteboard::{
        ClipboardPayload, read_clipboard_from, read_general_clipboard, read_general_file_paths,
        read_general_text, write_general_files, write_general_selection, write_general_text,
    };
    use glance_macos::shelf::{create_security_scoped_bookmark, generate_thumbnail_async};
    use objc2::AnyThread;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2_app_kit::{
        NSBitmapFormat, NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey,
        NSDeviceRGBColorSpace, NSEvent, NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL,
        NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardTypeURL,
        NSPasteboardWriting, NSRunningApplication, NSWorkspace,
    };
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};

    struct PasteboardSnapshot {
        items: Vec<Vec<(String, Vec<u8>)>>,
    }

    impl PasteboardSnapshot {
        fn capture(pasteboard: &NSPasteboard) -> Self {
            let items = pasteboard
                .pasteboardItems()
                .map(|items| {
                    items
                        .to_vec()
                        .into_iter()
                        .map(|item| {
                            item.types()
                                .to_vec()
                                .into_iter()
                                .filter_map(|data_type| {
                                    item.dataForType(&data_type)
                                        .map(|data| (data_type.to_string(), data.to_vec()))
                                })
                                .collect()
                        })
                        .collect()
                })
                .unwrap_or_default();
            Self { items }
        }

        fn restore(&self, pasteboard: &NSPasteboard) {
            pasteboard.clearContents();
            if self.items.is_empty() {
                return;
            }
            let restored: Vec<Retained<NSPasteboardItem>> = self
                .items
                .iter()
                .map(|types| {
                    let item = NSPasteboardItem::new();
                    for (name, bytes) in types {
                        let data_type = NSString::from_str(name);
                        let data = NSData::with_bytes(bytes);
                        let _ = item.setData_forType(&data, &data_type);
                    }
                    item
                })
                .collect();
            let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = restored
                .into_iter()
                .map(ProtocolObject::from_retained)
                .collect();
            let _ = pasteboard.writeObjects(&NSArray::from_retained_slice(&objects));
        }
    }

    struct ClipboardGuard {
        pasteboard: Retained<NSPasteboard>,
        snapshot: PasteboardSnapshot,
    }

    impl ClipboardGuard {
        fn capture() -> Self {
            let pasteboard = NSPasteboard::generalPasteboard();
            let snapshot = PasteboardSnapshot::capture(&pasteboard);
            Self {
                pasteboard,
                snapshot,
            }
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            self.snapshot.restore(&self.pasteboard);
        }
    }

    fn frontmost_pid() -> Option<i32> {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app: Retained<NSRunningApplication>| app.processIdentifier())
    }

    /// A quiet host has a stationary cursor and an unchanged frontmost app for long enough
    /// that exact focus/cursor equality across the run is meaningful. This is the user's live
    /// Mac, so on a busy host the strict equality check is skipped rather than failing on the
    /// user's own mouse or app switch (the same gate `quicklook_live` uses).
    fn host_is_quiet() -> bool {
        let start = std::time::Instant::now();
        let mut last_cursor = NSEvent::mouseLocation();
        let mut last_front = frontmost_pid();
        let mut stable_since = std::time::Instant::now();
        while stable_since.elapsed() < Duration::from_millis(900) {
            if start.elapsed() > Duration::from_secs(3) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
            let cursor = NSEvent::mouseLocation();
            let front = frontmost_pid();
            if (cursor.x, cursor.y) != (last_cursor.x, last_cursor.y) || front != last_front {
                last_cursor = cursor;
                last_front = front;
                stable_since = std::time::Instant::now();
            }
        }
        true
    }

    fn pasteboard_types(pasteboard: &NSPasteboard) -> Vec<String> {
        let mut types: Vec<String> = pasteboard
            .types()
            .map(|types| types.to_vec().into_iter().map(|t| t.to_string()).collect())
            .unwrap_or_default();
        types.sort();
        types
    }

    /// Produces real PNG and TIFF encodings of the same 160×100 bitmap through AppKit, so the
    /// live test exercises the same bytes a screenshot or an image-copying app publishes.
    fn image_representations(width: isize, height: isize) -> (Vec<u8>, Vec<u8>) {
        assert!(width > 0 && height > 0);
        // SAFETY: null planes ask AppKit to allocate a width×height RGBA8 backing store; the
        // static device RGB color-space name is valid for the whole run.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                width,
                height,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                NSBitmapFormat::AlphaNonpremultiplied,
                width * 4,
                32,
            )
        }
        .expect("create bitmap representation");
        let data = rep.bitmapData();
        assert!(!data.is_null(), "bitmap representation owns pixel storage");
        // SAFETY: `rep` owns `width * height * 4` bytes and we stay inside that buffer.
        let pixels = unsafe { std::slice::from_raw_parts_mut(data, (width * height * 4) as usize) };
        for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel.copy_from_slice(&[(index % 251) as u8, 64, 200, 255]);
        }

        let properties: Retained<NSDictionary<NSBitmapImageRepPropertyKey, AnyObject>> =
            NSDictionary::new();
        // SAFETY: the property dictionary is empty and typed for the documented keys.
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
        }
        .expect("encode PNG");
        // SAFETY: same empty, correctly typed property dictionary.
        let tiff = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::TIFF, &properties)
        }
        .expect("encode TIFF");
        (png.to_vec(), tiff.to_vec())
    }

    /// Replaces a pasteboard's contents with any combination of one image and text, in the
    /// exact flavors a real copy publishes.
    fn write_image_board(
        pasteboard: &NSPasteboard,
        png: Option<&[u8]>,
        tiff: Option<&[u8]>,
        text: Option<&str>,
    ) {
        write_image_board_with_extra(pasteboard, png, tiff, text, &[]);
    }

    /// [`write_image_board`] plus arbitrary extra pasteboard flavors, used to reproduce the
    /// legacy `NSImage` signature a native screenshot/copy publishes.
    fn write_image_board_with_extra(
        pasteboard: &NSPasteboard,
        png: Option<&[u8]>,
        tiff: Option<&[u8]>,
        text: Option<&str>,
        extra: &[(&str, &[u8])],
    ) {
        pasteboard.clearContents();
        let item = NSPasteboardItem::new();
        // SAFETY: the pasteboard type constants are process-wide AppKit statics.
        let (png_type, tiff_type, string_type) = unsafe {
            (
                NSPasteboardTypePNG,
                NSPasteboardTypeTIFF,
                NSPasteboardTypeString,
            )
        };
        if let Some(bytes) = png {
            assert!(
                item.setData_forType(&NSData::with_bytes(bytes), png_type),
                "pasteboard item must accept PNG data"
            );
        }
        if let Some(bytes) = tiff {
            assert!(
                item.setData_forType(&NSData::with_bytes(bytes), tiff_type),
                "pasteboard item must accept TIFF data"
            );
        }
        for (name, bytes) in extra {
            let data_type = NSString::from_str(name);
            assert!(
                item.setData_forType(&NSData::with_bytes(bytes), &data_type),
                "pasteboard item must accept the extra flavor {name}"
            );
        }
        if let Some(value) = text {
            assert!(
                item.setString_forType(&NSString::from_str(value), string_type),
                "pasteboard item must accept text"
            );
        }
        let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
            vec![ProtocolObject::from_retained(item)];
        assert!(
            pasteboard.writeObjects(&NSArray::from_retained_slice(&objects)),
            "writing the image pasteboard must succeed"
        );
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(33);
        out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        out
    }

    fn live_config() -> NotchConfig {
        NotchConfig {
            hover_delay: Duration::from_millis(200),
            leave_delay: Duration::from_millis(250),
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        }
    }

    fn built_in_display() -> DisplayGeometry {
        DisplayGeometry {
            uuid: "PASTEBOARD-LIVE-UUID".into(),
            display_id: 1,
            name: Some("Built-in Retina Display".into()),
            frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
            visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
            scale: 2.0,
            safe_area_top: 38.0,
            aux_top_left_width: 657.0,
            aux_top_right_width: 657.0,
            is_primary: true,
        }
    }

    fn new_session() -> NotchSession<FakePlatform> {
        NotchSession::start(live_config(), FakePlatform::new(vec![built_in_display()]))
    }

    /// Runs the same event the app dispatches after a clipboard image is materialized.
    fn stage_pasted_image(path: &Path, display_name: &str) -> NotchSession<FakePlatform> {
        let mut session = new_session();
        session.dispatch(PlatformEvent::ShelfImagePasted {
            path: path.to_path_buf(),
            display_name: display_name.to_string(),
        });
        session
    }

    /// Proves the pasted image became exactly one highlighted file entry, page 0, with the
    /// human title (never the cache hash), and that bookmark preparation (which generates the
    /// QuickLook thumbnail) was requested for it.
    fn assert_staged_once_with_thumbnail(
        session: &NotchSession<FakePlatform>,
        path: &Path,
        title: &str,
    ) {
        assert_eq!(
            session.machine().phase(),
            NotchPhase::ExpandedNotch,
            "a pasted image must open the notch"
        );
        assert_eq!(
            session.machine().active_tab(),
            NotchTab::Shelf,
            "a pasted image must switch to the Shelf tab"
        );
        assert_eq!(session.machine().shelf().page(), 0);
        let items = session.machine().shelf().items();
        assert_eq!(items.len(), 1, "one clipboard image is one Shelf entry");
        assert_eq!(
            items[0].display_name(),
            title,
            "the Shelf title must be the human name"
        );
        assert!(
            matches!(items[0].display_name(), "Screenshot" | "Pasted Image"),
            "the tile title must never be the cache hash: {}",
            items[0].display_name()
        );
        let file = items[0]
            .as_file()
            .expect("a pasted image must be a file entry");
        assert_eq!(file.path, path);
        assert_eq!(
            file.display_name_override.as_deref(),
            Some(title),
            "the title is persisted as the display-name override"
        );
        assert!(
            file.display_name.contains("Pasted Image "),
            "the real content-addressed name stays on disk: {}",
            file.display_name
        );
        assert_eq!(
            session.machine().shelf().selected_id(),
            Some(file.id.as_str())
        );
        assert!(session.machine().shelf().is_highlighted(&file.id));

        let commands = session.platform().commands();
        assert!(
            commands.iter().any(|command| matches!(
                command,
                PlatformCommand::PrepareShelfItem { path: prepared, .. } if prepared == path
            )),
            "the pasted image must be prepared like any pasted file"
        );
        assert!(
            commands.iter().any(|command| matches!(
                command,
                PlatformCommand::PrepareShelfItem {
                    path: prepared,
                    export_name: Some(export_name),
                    ..
                } if prepared == path && export_name == title
            )),
            "the prepared image must ask for a friendly outbound file name"
        );
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, PlatformCommand::SaveShelf(_))),
            "pasting must persist the staged image"
        );
    }

    /// Runs the production paste worker and waits for its Shelf event.
    fn materialize_pasted_image_now(
        data: &[u8],
        display_name: &str,
    ) -> Result<std::path::PathBuf, String> {
        type PasteOutcome = (
            std::sync::Mutex<Option<Result<std::path::PathBuf, String>>>,
            std::sync::Condvar,
        );
        let slot: std::sync::Arc<PasteOutcome> =
            std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let callback_slot = std::sync::Arc::clone(&slot);
        glance_macos::drop::materialize_pasted_image(
            data.to_vec(),
            display_name.to_string(),
            std::sync::Arc::new(move |event| {
                let outcome = match event {
                    PlatformEvent::ShelfImagePasted { path, .. } => Ok(path),
                    PlatformEvent::DropPayloadRejected { message, .. } => Err(message),
                    _ => return,
                };
                if let Ok(mut guard) = callback_slot.0.lock() {
                    *guard = Some(outcome);
                    callback_slot.1.notify_one();
                }
            }),
        );
        let mut guard = slot.0.lock().expect("paste materializer mutex");
        while guard.is_none() {
            let (next, timeout) = slot
                .1
                .wait_timeout(guard, Duration::from_secs(15))
                .expect("wait for paste materializer");
            guard = next;
            if timeout.timed_out() {
                return Err(String::from("paste materializer timed out"));
            }
        }
        guard.take().expect("outcome was set")
    }

    fn thumbnail_for(path: &Path) -> Option<ThumbnailImage> {
        let slot: std::sync::Arc<(
            std::sync::Mutex<Option<Option<ThumbnailImage>>>,
            std::sync::Condvar,
        )> = std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let callback_slot = std::sync::Arc::clone(&slot);
        generate_thumbnail_async(path.to_path_buf(), None, move |result| {
            if let Ok(mut guard) = callback_slot.0.lock() {
                *guard = Some(result);
                callback_slot.1.notify_one();
            }
        });
        let mut guard = slot.0.lock().expect("thumbnail mutex");
        while guard.is_none() {
            let (next, timeout) = slot
                .1
                .wait_timeout(guard, Duration::from_secs(15))
                .expect("wait for QuickLook thumbnail");
            guard = next;
            if timeout.timed_out() {
                return None;
            }
        }
        guard.take().flatten()
    }

    // SAFETY: `NSPasteboardTypeString` is a process-wide AppKit constant valid for the run.
    let string_type = unsafe { NSPasteboardTypeString };

    let guard = ClipboardGuard::capture();
    let baseline_text = read_general_text();
    let baseline_files = read_general_file_paths();
    let baseline_types = pasteboard_types(&guard.pasteboard);
    let quiet = host_is_quiet();
    let frontmost_before = frontmost_pid();
    let cursor_before = NSEvent::mouseLocation();

    let tmp = std::env::temp_dir().join(format!("glance-pasteboard-live-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&tmp));
    std::fs::create_dir_all(&tmp).expect("create clipboard temp dir");
    let file_a = tmp.join("Glance Clipboard A.txt");
    let file_b = tmp.join("Glance Clipboard B.md");
    std::fs::write(&file_a, b"Glance clipboard A\n").expect("write file A");
    std::fs::write(&file_b, b"Glance clipboard B\n").expect("write file B");

    // 1. Plain UTF-8 text round-trips exactly through the general pasteboard.
    let text = "line one\nline two — café 🎛\n";
    assert!(
        write_general_text(text),
        "writing plain UTF-8 text must succeed"
    );
    assert_eq!(
        read_general_text().as_deref(),
        Some(text),
        "the reader must return the exact text the writer staged"
    );
    let plain = guard
        .pasteboard
        .stringForType(string_type)
        .map(|s| s.to_string());
    assert_eq!(
        plain.as_deref(),
        Some(text),
        "the write must use the plain NSPasteboardTypeString flavor"
    );

    // 2. The write side accepts exactly 64 KiB and rejects empty/over-cap text whole.
    let exact = "x".repeat(SHELF_TEXT_MAX_BYTES);
    assert!(
        write_general_text(&exact),
        "a snippet at exactly 64 KiB is legal"
    );
    assert_eq!(read_general_text().as_deref(), Some(exact.as_str()));
    assert!(!write_general_text(""), "empty text is refused");
    assert_eq!(
        read_general_text().as_deref(),
        Some(exact.as_str()),
        "a rejected write leaves the previous pasteboard untouched"
    );
    assert!(
        !write_general_text(&"y".repeat(SHELF_TEXT_MAX_BYTES + 1)),
        "over-cap text is refused whole, never truncated"
    );
    assert_eq!(read_general_text().as_deref(), Some(exact.as_str()));

    // 3. The read side rejects over-cap raw pasteboard data before producing a snippet.
    let over_cap = "z".repeat(SHELF_TEXT_MAX_BYTES + 1);
    guard.pasteboard.clearContents();
    assert!(
        guard
            .pasteboard
            .setString_forType(&NSString::from_str(&over_cap), string_type,)
    );
    assert_eq!(read_general_text(), None, "over-cap data is refused whole");

    // 4. Empty and invalid-UTF-8 data is not a plain-text snippet.
    guard.pasteboard.clearContents();
    assert_eq!(read_general_text(), None, "an empty pasteboard has no text");
    guard.pasteboard.clearContents();
    assert!(
        guard
            .pasteboard
            .setData_forType(Some(&NSData::with_bytes(&[0x66, 0x80, 0x67])), string_type,)
    );
    assert_eq!(read_general_text(), None, "invalid UTF-8 is refused");

    // 5. A file copy writes real file URLs plus the path fallback, and reads back as files.
    let spec_a = ShareFileSpec {
        path: file_a.clone(),
        bookmark_b64: None,
    };
    let spec_b = ShareFileSpec {
        path: file_b.clone(),
        bookmark_b64: None,
    };
    assert!(
        write_general_files(std::slice::from_ref(&spec_a)),
        "copying one staged file must write the pasteboard"
    );
    let one_item = guard
        .pasteboard
        .pasteboardItems()
        .map(|items| items.to_vec())
        .unwrap_or_default();
    assert_eq!(one_item.len(), 1, "one copied file is one pasteboard item");
    let item = &one_item[0];
    // SAFETY: the three pasteboard type constants are process-wide immutable AppKit statics.
    let (file_type, url_type, text_type) = unsafe {
        (
            NSPasteboardTypeFileURL,
            NSPasteboardTypeURL,
            NSPasteboardTypeString,
        )
    };
    let file_url = item
        .stringForType(file_type)
        .map(|value| value.to_string())
        .expect("a copied file must publish public.file-url");
    let general_url = item
        .stringForType(url_type)
        .map(|value| value.to_string())
        .expect("a copied file must publish public.url");
    assert_eq!(
        file_url, general_url,
        "public.file-url and public.url carry the same file URL"
    );
    assert!(
        file_url.starts_with("file://"),
        "the copy must be a real file URL, not a bare path: {file_url}"
    );
    assert_eq!(
        item.stringForType(text_type).map(|value| value.to_string()),
        Some(file_a.to_string_lossy().into_owned()),
        "the path string rides only as the text-only fallback"
    );
    let read_back = read_general_file_paths();
    assert_eq!(read_back.len(), 1, "the file URL reads back as one path");
    assert_eq!(
        std::fs::canonicalize(&read_back[0]).expect("canonical read path"),
        std::fs::canonicalize(&file_a).expect("canonical source"),
        "the reader must resolve the real source path"
    );
    assert_eq!(
        read_general_text().as_deref(),
        Some(file_a.to_string_lossy().as_ref()),
        "the path fallback is present on the same clipboard; the app must prefer the file URLs"
    );
    assert_eq!(
        std::fs::read(&file_a).expect("read source after copy"),
        b"Glance clipboard A\n",
        "copying a file must never move, delete, or rewrite it"
    );

    // 6. Multiple files keep their order as separate pasteboard items.
    assert!(write_general_files(&[spec_a.clone(), spec_b.clone()]));
    let read_back = read_general_file_paths();
    assert_eq!(read_back.len(), 2, "both copied files must read back");
    assert_eq!(
        std::fs::canonicalize(&read_back[0]).expect("canonical first"),
        std::fs::canonicalize(&file_a).expect("canonical A")
    );
    assert_eq!(
        std::fs::canonicalize(&read_back[1]).expect("canonical second"),
        std::fs::canonicalize(&file_b).expect("canonical B")
    );
    assert!(
        file_a.exists() && file_b.exists(),
        "a multi-file copy leaves every source in place"
    );

    // 7. A mixed selection writes files and texts together in one call: because a second
    //    clear+write would drop the first kind, both surviving proves the single write.
    let mixed_text = "Glance mixed selection — notes ✓";
    assert!(
        write_general_selection(&[
            ShelfClipboardItem::File(spec_a.clone()),
            ShelfClipboardItem::Text(mixed_text.to_string()),
            ShelfClipboardItem::File(spec_b.clone()),
        ]),
        "a mixed file + text selection must write in one call"
    );
    let mixed_items = guard
        .pasteboard
        .pasteboardItems()
        .map(|items| items.to_vec())
        .unwrap_or_default();
    assert_eq!(
        mixed_items.len(),
        3,
        "one pasteboard item per selected file or text snippet"
    );
    let mixed_url_0 = mixed_items[0]
        .stringForType(file_type)
        .map(|value| value.to_string())
        .expect("first file item publishes a file URL");
    let mixed_url_2 = mixed_items[2]
        .stringForType(file_type)
        .map(|value| value.to_string())
        .expect("second file item publishes a file URL");
    assert!(
        mixed_url_0.starts_with("file://") && mixed_url_0.contains("Glance%20Clipboard%20A.txt"),
        "the first selected file keeps its URL: {mixed_url_0}"
    );
    assert!(
        mixed_url_2.starts_with("file://") && mixed_url_2.contains("Glance%20Clipboard%20B.md"),
        "the second selected file keeps its URL: {mixed_url_2}"
    );
    assert_eq!(
        mixed_items[1]
            .stringForType(text_type)
            .map(|value| value.to_string()),
        Some(mixed_text.to_string()),
        "the selected text snippet is its own pasteboard item"
    );
    assert!(
        mixed_items[1].stringForType(file_type).is_none(),
        "a text snippet never carries a file URL"
    );
    let mixed_files = read_general_file_paths();
    assert_eq!(mixed_files.len(), 2, "both files coexist with the text");
    assert_eq!(
        std::fs::canonicalize(&mixed_files[0]).expect("canonical mixed A"),
        std::fs::canonicalize(&file_a).expect("canonical A")
    );
    assert_eq!(
        std::fs::canonicalize(&mixed_files[1]).expect("canonical mixed B"),
        std::fs::canonicalize(&file_b).expect("canonical B")
    );

    // 8. An invalid copy is refused whole and leaves the previous clipboard untouched.
    assert!(write_general_text("keep this clipboard"));
    assert!(
        !write_general_files(&[ShareFileSpec {
            path: tmp.join("does-not-exist.txt"),
            bookmark_b64: None,
        }]),
        "a copy with no resolvable file must fail"
    );
    assert_eq!(
        read_general_text().as_deref(),
        Some("keep this clipboard"),
        "a refused copy must not clear or overwrite the clipboard"
    );

    // 9. The write and read sides are bounded by the 16-entry Shelf cap.
    let many_specs: Vec<ShareFileSpec> = (0..SHELF_MAX_ITEMS + 1)
        .map(|i| {
            let path = tmp.join(format!("Bound-{i:02}.txt"));
            std::fs::write(&path, format!("bound {i}\n")).expect("write bound file");
            ShareFileSpec {
                path,
                bookmark_b64: None,
            }
        })
        .collect();
    assert!(write_general_files(&many_specs));
    assert_eq!(
        guard
            .pasteboard
            .pasteboardItems()
            .map(|items| items.to_vec().len())
            .unwrap_or_default(),
        SHELF_MAX_ITEMS,
        "the pasteboard writer must stop at the Shelf item cap"
    );
    assert_eq!(
        read_general_file_paths().len(),
        SHELF_MAX_ITEMS,
        "the pasteboard reader must stop at the Shelf item cap"
    );

    // 10. A stale path resolves through its security-scoped bookmark when the file moved.
    let original = tmp.join("Moved Original.txt");
    std::fs::write(&original, b"moved contents\n").expect("write moved original");
    let bookmark = create_security_scoped_bookmark(&original).expect("create scoped bookmark");
    let renamed = tmp.join("Moved Renamed.txt");
    std::fs::rename(&original, &renamed).expect("rename moved file");
    assert!(
        write_general_files(&[ShareFileSpec {
            path: original,
            bookmark_b64: Some(encode_base64(&bookmark)),
        }]),
        "a stale staged path must resolve through its bookmark"
    );
    let moved_back = read_general_file_paths();
    assert_eq!(moved_back.len(), 1);
    assert_eq!(
        std::fs::canonicalize(&moved_back[0]).expect("canonical moved"),
        std::fs::canonicalize(&renamed).expect("canonical renamed"),
        "the copied URL must point at the file's tracked location"
    );

    // 11. On a quiet host the live path never activates another app, takes focus, or warps the
    //     cursor. A busy host (the user moving the mouse) skips the strict equality check.
    if quiet {
        assert_eq!(
            frontmost_pid(),
            frontmost_before,
            "pasteboard copy must not change the frontmost application"
        );
        let cursor_after = NSEvent::mouseLocation();
        assert_eq!(
            (cursor_after.x, cursor_after.y),
            (cursor_before.x, cursor_before.y),
            "pasteboard copy must not move the cursor"
        );
    }

    // 12. PNG-only: one image payload, one content-addressed cache file, one staged entry with
    //     a real QuickLook thumbnail. The PNG and TIFF encodings come from AppKit, so these are
    //     the same bytes a screenshot or an image-copying app publishes.
    let (png_bytes, tiff_bytes) = image_representations(160, 100);
    assert!(!png_bytes.is_empty() && !tiff_bytes.is_empty());
    let image_board = NSPasteboard::pasteboardWithUniqueName();
    let cache_root = tmp.join("image-cache");
    std::fs::create_dir_all(&cache_root).expect("create image cache root");
    let mut cache = DropCache::new(&cache_root, DropCacheLimits::default());

    write_image_board(&image_board, Some(&png_bytes), None, None);
    let payload = read_clipboard_from(&image_board)
        .expect("PNG-only clipboard must read")
        .expect("PNG-only clipboard must have a payload");
    let ClipboardPayload::Image {
        format,
        data,
        display_name,
    } = payload
    else {
        panic!("PNG-only clipboard must read as an image, got {payload:?}");
    };
    assert_eq!(format, ImageFormat::Png);
    assert_eq!(data, png_bytes, "the PNG bytes must round-trip exactly");
    assert_eq!(
        display_name, "Pasted Image",
        "UTI image data alone is not a screenshot signature"
    );
    let png_path = cache
        .materialize_image_content_addressed("Pasted Image", &data, DropCacheRetention::Retained)
        .expect("materialize the pasted PNG");
    assert_eq!(png_path.extension().and_then(|e| e.to_str()), Some("png"));
    assert_eq!(
        std::fs::read(&png_path).expect("read cached PNG"),
        png_bytes
    );
    let session = stage_pasted_image(&png_path, &display_name);
    assert_staged_once_with_thumbnail(&session, &png_path, &display_name);
    let thumbnail = thumbnail_for(&png_path).expect("QuickLook must thumbnail the pasted PNG");
    assert!(thumbnail.width > 0 && thumbnail.height > 0);
    assert!(
        thumbnail.width <= 96 && thumbnail.height <= 96,
        "the thumbnail must stay inside the shelf bound: {}×{}",
        thumbnail.width,
        thumbnail.height
    );

    // 13. TIFF-only: the same path accepts the other encoding macOS publishes.
    write_image_board(&image_board, None, Some(&tiff_bytes), None);
    let payload = read_clipboard_from(&image_board)
        .expect("TIFF-only clipboard must read")
        .expect("TIFF-only clipboard must have a payload");
    let ClipboardPayload::Image {
        format,
        data,
        display_name,
    } = payload
    else {
        panic!("TIFF-only clipboard must read as an image, got {payload:?}");
    };
    assert_eq!(format, ImageFormat::Tiff);
    assert_eq!(data, tiff_bytes, "the TIFF bytes must round-trip exactly");
    assert_eq!(display_name, "Pasted Image");
    // The Shelf stores every pasted image as PNG: the TIFF conversion happens on the paste
    // worker thread before the content-addressed materialization, so the cache, thumbnail and
    // friendly drag-out export are all `.png`.
    let tiff_path = materialize_pasted_image_now(&data, &display_name)
        .expect("TIFF-only paste must materialize");
    assert_eq!(
        tiff_path.extension().and_then(|e| e.to_str()),
        Some("png"),
        "a TIFF-only clipboard must be stored as PNG, got {}",
        tiff_path.display()
    );
    let stored_png = std::fs::read(&tiff_path).expect("read converted paste");
    assert!(
        stored_png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "the stored bytes must be a real PNG"
    );
    assert_ne!(
        stored_png, tiff_bytes,
        "the TIFF must actually be converted"
    );
    let converted = glance_core::drop_payload::probe_image(&stored_png)
        .expect("the converted PNG must pass the bounded probe");
    assert_eq!(converted.format, ImageFormat::Png);
    assert_eq!((converted.width, converted.height), (160, 100));
    let session = stage_pasted_image(&tiff_path, &display_name);
    assert_staged_once_with_thumbnail(&session, &tiff_path, &display_name);
    thumbnail_for(&tiff_path).expect("QuickLook must thumbnail the converted pasted PNG");
    std::fs::remove_file(&tiff_path).ok();

    // 14. PNG and TIFF together: PNG is preferred. AppKit also adds its legacy `NSImage`
    //     flavors to this board (as it does to any AppKit-written image), yet the title stays
    //     "Pasted Image": those flavors are not a screenshot signal.
    write_image_board(&image_board, Some(&png_bytes), Some(&tiff_bytes), None);
    let declared = pasteboard_types(&image_board);
    assert!(
        declared
            .iter()
            .any(|name| name == "NeXT TIFF v4.0 pasteboard type")
            && declared
                .iter()
                .any(|name| name == "Apple PNG pasteboard type"),
        "AppKit must be adding its legacy image flavors for this regression to be live: {declared:?}"
    );
    let payload = read_clipboard_from(&image_board)
        .expect("PNG+TIFF clipboard must read")
        .expect("PNG+TIFF clipboard must have a payload");
    let ClipboardPayload::Image {
        format,
        data,
        display_name,
    } = payload
    else {
        panic!("PNG+TIFF clipboard must read as an image, got {payload:?}");
    };
    assert_eq!(format, ImageFormat::Png, "PNG must win over TIFF");
    assert_eq!(data, png_bytes);
    assert_eq!(display_name, "Pasted Image");

    // The screenshot tool's own pasteboard marker is decisive too.
    write_image_board_with_extra(
        &image_board,
        Some(&png_bytes),
        None,
        None,
        &[("com.apple.screencapture", b"1")],
    );
    let payload = read_clipboard_from(&image_board)
        .expect("screenshot-marker clipboard must read")
        .expect("screenshot-marker clipboard must have a payload");
    assert!(
        matches!(
            payload,
            ClipboardPayload::Image {
                ref display_name,
                ..
            } if display_name == "Screenshot"
        ),
        "the screenshot marker must title the entry Screenshot, got {payload:?}"
    );

    // A corrupt PNG with a valid TIFF still pastes the usable encoding.
    write_image_board(
        &image_board,
        Some(&[0x89, b'P', b'N', b'G']),
        Some(&tiff_bytes),
        None,
    );
    let payload = read_clipboard_from(&image_board)
        .expect("a valid TIFF must be used when the PNG is malformed")
        .expect("malformed PNG + valid TIFF must have a payload");
    assert!(
        matches!(
            payload,
            ClipboardPayload::Image {
                format: ImageFormat::Tiff,
                ..
            }
        ),
        "a malformed PNG must fall through to a valid TIFF, got {payload:?}"
    );

    // 15. A repeat paste resolves to the same cache file and does not duplicate the entry.
    assert_eq!(
        cache.len(),
        1,
        "the PNG clipboard entry is the only one in this direct test cache"
    );
    let repeat_path = cache
        .materialize_image_content_addressed(
            "Pasted Image",
            &png_bytes,
            DropCacheRetention::Retained,
        )
        .expect("repeat paste");
    assert_eq!(
        repeat_path, png_path,
        "identical image bytes must not be staged twice"
    );
    assert_eq!(cache.len(), 1, "a repeat paste must not add a cache entry");
    let mut session = stage_pasted_image(&png_path, "Pasted Image");
    session.dispatch(PlatformEvent::ShelfImagePasted {
        path: png_path.clone(),
        display_name: String::from("Pasted Image"),
    });
    assert_eq!(
        session.machine().shelf().items().len(),
        1,
        "a repeat paste must not duplicate the Shelf entry"
    );
    assert_eq!(
        session.machine().shelf().items()[0].display_name(),
        "Pasted Image",
        "the repeated entry keeps its human title"
    );

    // 16. Oversize and malformed images are refused by the reader and surface the existing
    //     Shelf rejection badge without writing a cache file.
    let oversized = png_header(9000, 100);
    write_image_board(&image_board, Some(&oversized), None, None);
    let error = read_clipboard_from(&image_board).expect_err("an oversize image is refused");
    assert!(
        matches!(
            &error,
            DropPayloadError::ImageTooLarge {
                width: 9000,
                height: 100
            }
        ),
        "unexpected error: {error:?}"
    );
    let files_before = std::fs::read_dir(&cache_root)
        .expect("read cache root")
        .count();
    assert!(
        cache
            .materialize_image_content_addressed(
                "Pasted Image",
                &oversized,
                DropCacheRetention::Retained
            )
            .is_err(),
        "the cache must refuse the oversize image too"
    );
    assert_eq!(
        std::fs::read_dir(&cache_root)
            .expect("read cache root")
            .count(),
        files_before,
        "a rejected image must not leave a file behind"
    );

    let mut rejection = new_session();
    rejection.dispatch(PlatformEvent::DropPayloadRejected {
        zone: DropZone::Shelf,
        message: error.message(),
    });
    assert_eq!(rejection.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(rejection.machine().active_tab(), NotchTab::Shelf);
    let badge = rejection
        .machine()
        .drop()
        .rejection()
        .expect("the existing rejection badge is visible");
    assert_eq!(badge.zone(), DropZone::Shelf);
    assert!(
        badge.message().contains("Image too large"),
        "badge message: {}",
        badge.message()
    );

    write_image_board(&image_board, Some(&[0x89, b'P', b'N', b'G']), None, None);
    assert!(
        matches!(
            read_clipboard_from(&image_board),
            Err(DropPayloadError::MalformedImage(_))
        ),
        "a truncated PNG header must be refused"
    );

    // 17. Files keep priority over images, images over text, and text is the fallback.
    let priority_file = tmp.join("Clipboard Priority.png");
    std::fs::write(&priority_file, &png_bytes).expect("write priority image file");
    image_board.clearContents();
    let item = NSPasteboardItem::new();
    let file_url = objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(
        &priority_file.to_string_lossy(),
    ))
    .absoluteString()
    .expect("file URL");
    // SAFETY: the pasteboard type constants are process-wide AppKit statics.
    let (file_type, png_type, string_type) = unsafe {
        (
            NSPasteboardTypeFileURL,
            NSPasteboardTypePNG,
            NSPasteboardTypeString,
        )
    };
    assert!(item.setString_forType(&file_url, file_type));
    assert!(item.setData_forType(&NSData::with_bytes(&png_bytes), png_type));
    assert!(item.setString_forType(&NSString::from_str("fallback text"), string_type));
    let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
        vec![ProtocolObject::from_retained(item)];
    assert!(image_board.writeObjects(&NSArray::from_retained_slice(&objects)));
    let payload = read_clipboard_from(&image_board)
        .expect("combined clipboard must read")
        .expect("combined clipboard must have a payload");
    let ClipboardPayload::Files(paths) = payload else {
        panic!("file URLs must win over image and text, got {payload:?}");
    };
    assert_eq!(paths.len(), 1);
    assert_eq!(
        std::fs::canonicalize(&paths[0]).expect("canonical priority file"),
        std::fs::canonicalize(&priority_file).expect("canonical priority source")
    );

    write_image_board(&image_board, Some(&png_bytes), None, Some("fallback text"));
    let payload = read_clipboard_from(&image_board)
        .expect("image+text clipboard must read")
        .expect("image+text clipboard must have a payload");
    assert!(
        matches!(
            payload,
            ClipboardPayload::Image {
                format: ImageFormat::Png,
                ref display_name,
                ..
            } if display_name == "Pasted Image"
        ),
        "an image with a text companion must stay Pasted Image, got {payload:?}"
    );

    image_board.clearContents();
    assert!(image_board.setString_forType(&NSString::from_str("only text"), string_type));
    let payload = read_clipboard_from(&image_board)
        .expect("text-only clipboard must read")
        .expect("text-only clipboard must have a payload");
    assert_eq!(payload, ClipboardPayload::Text(String::from("only text")));

    image_board.clearContents();
    assert!(
        read_clipboard_from(&image_board)
            .expect("empty clipboard must read")
            .is_none(),
        "an empty clipboard has no payload"
    );

    // 18. The production entry point reads the general pasteboard too; the restore guard below
    //     then proves the user's original clipboard came back intact.
    guard.pasteboard.clearContents();
    assert!(
        guard
            .pasteboard
            .setData_forType(Some(&NSData::with_bytes(&png_bytes)), png_type)
    );
    let payload = read_general_clipboard()
        .expect("general clipboard image must read")
        .expect("general clipboard image must have a payload");
    assert!(
        matches!(
            payload,
            ClipboardPayload::Image {
                format: ImageFormat::Png,
                ref display_name,
                ..
            } if display_name == "Pasted Image"
        ),
        "the general pasteboard must expose the same image payload"
    );

    // 19. None of the image reads or staging changed focus or the cursor (quiet host only).
    if quiet {
        assert_eq!(
            frontmost_pid(),
            frontmost_before,
            "image paste must not change the frontmost application"
        );
        let cursor_final = NSEvent::mouseLocation();
        assert_eq!(
            (cursor_final.x, cursor_final.y),
            (cursor_before.x, cursor_before.y),
            "image paste must not move the cursor"
        );
    } else {
        eprintln!("pasteboard_live: busy host, strict focus/cursor equality skipped");
    }

    // Restore the user's clipboard and prove the original text flavor/types came back. Drop
    // repeats the restore harmlessly on success and runs it on unwind when an assertion fails.
    guard.snapshot.restore(&guard.pasteboard);
    assert_eq!(
        read_general_text(),
        baseline_text,
        "the original pasteboard text must be restored"
    );
    assert_eq!(
        read_general_file_paths(),
        baseline_files,
        "the original pasteboard file items must be restored"
    );
    assert_eq!(
        pasteboard_types(&guard.pasteboard),
        baseline_types,
        "the original pasteboard types must be restored"
    );
    drop(guard);
    if let Err(err) = std::fs::remove_dir_all(&tmp) {
        eprintln!("pasteboard_live temp cleanup {}: {err}", tmp.display());
    }
    eprintln!(
        "pasteboard_live OK: roundtrip={} chars, exact_cap={}B, over_cap_rejected, invalid_utf8_rejected, file_url_roundtrip, multi_file_order, mixed_file_text_one_write, cap={}, bookmark_moved_file, png_only, tiff_only, png_over_tiff, screenshot_title, pasted_image_title, image_stage_thumbnail, repeat_paste_once, oversize_rejected, malformed_rejected, file_image_text_priority, general_pasteboard_image, focus_cursor_unchanged",
        text.chars().count(),
        SHELF_TEXT_MAX_BYTES,
        SHELF_MAX_ITEMS
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
