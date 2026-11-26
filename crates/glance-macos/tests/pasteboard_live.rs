//! Live macOS proof for the Shelf's general-pasteboard text path (`Cmd+C`/`Cmd+V`).
//!
//! The test snapshots and restores the user's real general pasteboard (items, types and data via
//! an RAII guard), then exercises the exact helper the app command sink calls:
//! - plain UTF-8 write/read round-trip through `NSPasteboardTypeString`;
//! - the 64 KiB cap accepts exactly the cap and rejects over-cap/empty writes whole;
//! - over-cap, empty, and invalid-UTF-8 pasteboard data is refused by the reader;
//! - the process/frontmost application and cursor are sampled before and after and must be
//!   unchanged (the pasteboard path never activates or warps).
//!
//! `harness = false`, main thread, no Glance window is created. The snapshot restore runs on
//! unwind too, so a failed assertion does not leave the user's clipboard replaced.

#[cfg(target_os = "macos")]
fn main() {
    use glance_core::shelf::SHELF_TEXT_MAX_BYTES;
    use glance_macos::pasteboard::{read_general_text, write_general_text};
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSEvent, NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting,
        NSRunningApplication, NSWorkspace,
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

    let guard = ClipboardGuard::capture();
    let baseline_text = read_general_text();
    let baseline_types = pasteboard_types(&guard.pasteboard);
    let frontmost_before = frontmost_pid();
    let cursor_before = NSEvent::mouseLocation();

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
    // SAFETY: `NSPasteboardTypeString` is a process-wide AppKit constant.
    let plain = guard
        .pasteboard
        .stringForType(unsafe { NSPasteboardTypeString })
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
    // SAFETY: process-wide AppKit constant; the pasteboard is live.
    assert!(
        guard
            .pasteboard
            .setString_forType(&NSString::from_str(&over_cap), unsafe {
                NSPasteboardTypeString
            },)
    );
    assert_eq!(read_general_text(), None, "over-cap data is refused whole");

    // 4. Empty and invalid-UTF-8 data is not a plain-text snippet.
    guard.pasteboard.clearContents();
    assert_eq!(read_general_text(), None, "an empty pasteboard has no text");
    guard.pasteboard.clearContents();
    // SAFETY: process-wide AppKit constant; the pasteboard is live.
    assert!(
        guard
            .pasteboard
            .setData_forType(Some(&NSData::with_bytes(&[0x66, 0x80, 0x67])), unsafe {
                NSPasteboardTypeString
            },)
    );
    assert_eq!(read_general_text(), None, "invalid UTF-8 is refused");

    // 5. The live path never activates another app, takes focus, or warps the cursor.
    assert_eq!(
        frontmost_pid(),
        frontmost_before,
        "pasteboard text must not change the frontmost application"
    );
    let cursor_after = NSEvent::mouseLocation();
    assert_eq!(
        (cursor_after.x, cursor_after.y),
        (cursor_before.x, cursor_before.y),
        "pasteboard text must not move the cursor"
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
        pasteboard_types(&guard.pasteboard),
        baseline_types,
        "the original pasteboard types must be restored"
    );
    drop(guard);
    eprintln!(
        "pasteboard_live OK: roundtrip={} chars, exact_cap={}B, over_cap_rejected, invalid_utf8_rejected, focus_cursor_unchanged",
        text.chars().count(),
        SHELF_TEXT_MAX_BYTES
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
