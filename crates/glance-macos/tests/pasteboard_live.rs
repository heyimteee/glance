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
//! - the process/frontmost application and cursor are sampled before and after and must be
//!   unchanged (the pasteboard path never activates or warps).
//!
//! `harness = false`, main thread, no Glance window is created. The snapshot restore runs on
//! unwind too, so a failed assertion does not leave the user's clipboard replaced.

#[cfg(target_os = "macos")]
fn main() {
    use glance_core::platform::ShelfClipboardItem;
    use glance_core::share::ShareFileSpec;
    use glance_core::shelf::{SHELF_MAX_ITEMS, SHELF_TEXT_MAX_BYTES, encode_base64};
    use glance_macos::pasteboard::{
        read_general_file_paths, read_general_text, write_general_files, write_general_selection,
        write_general_text,
    };
    use glance_macos::shelf::create_security_scoped_bookmark;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSEvent, NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString,
        NSPasteboardTypeURL, NSPasteboardWriting, NSRunningApplication, NSWorkspace,
    };
    use objc2_foundation::{NSArray, NSData, NSString};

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

    fn pasteboard_types(pasteboard: &NSPasteboard) -> Vec<String> {
        let mut types: Vec<String> = pasteboard
            .types()
            .map(|types| types.to_vec().into_iter().map(|t| t.to_string()).collect())
            .unwrap_or_default();
        types.sort();
        types
    }

    // SAFETY: `NSPasteboardTypeString` is a process-wide AppKit constant valid for the run.
    let string_type = unsafe { NSPasteboardTypeString };

    let guard = ClipboardGuard::capture();
    let baseline_text = read_general_text();
    let baseline_files = read_general_file_paths();
    let baseline_types = pasteboard_types(&guard.pasteboard);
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

    // 11. The live path never activates another app, takes focus, or warps the cursor.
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
        "pasteboard_live OK: roundtrip={} chars, exact_cap={}B, over_cap_rejected, invalid_utf8_rejected, file_url_roundtrip, multi_file_order, mixed_file_text_one_write, cap={}, bookmark_moved_file, focus_cursor_unchanged",
        text.chars().count(),
        SHELF_TEXT_MAX_BYTES,
        SHELF_MAX_ITEMS
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
