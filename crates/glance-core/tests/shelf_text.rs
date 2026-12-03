use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, ShelfClipboardItem};
use glance_core::shelf::{
    BookmarkValidation, SHELF_MAX_ITEMS, SHELF_TEXT_MAX_BYTES, SHELF_TEXT_TOTAL_MAX_BYTES,
    ShelfEntry, ShelfFile, ShelfFileCategory, ShelfStore, ShelfText, decode_shelf_text_utf8,
    shelf_text_fits,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-text-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("temp dir cleanup {}: {err}", self.0.display());
        }
    }
}

fn mbp_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MBP-SHELF-TEXT-UUID".into(),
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

fn fast_config() -> NotchConfig {
    NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::from_millis(250),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    }
}

#[test]
fn text_entries_have_deterministic_identity_first_line_name_text_category_and_character_count() {
    let first = ShelfEntry::text("First line\nSecond line").expect("valid text entry");
    let second = ShelfEntry::text("First line\nSecond line").expect("same text entry");

    assert_eq!(first.id(), second.id(), "text ids must be deterministic");
    assert_eq!(first.display_name(), "First line");
    assert_eq!(first.category(), ShelfFileCategory::Text);
    assert_eq!(first.subtitle_label(), "22 characters");
    assert!(first.is_text());
    assert!(!first.is_file());
    assert_eq!(first.path(), None);

    let one = ShelfEntry::text("x").expect("single char");
    assert_eq!(one.subtitle_label(), "1 character");

    let different = ShelfEntry::text("Another snippet").expect("different text");
    assert_ne!(first.id(), different.id());

    let long_line = "a".repeat(80);
    let long = ShelfEntry::text(&long_line).expect("long first line");
    assert!(
        long.display_name().chars().count() <= 48,
        "display names are bounded for the 88 pt row"
    );
    assert!(long.display_name().ends_with('…'));

    assert!(ShelfEntry::text("").is_none(), "empty text is ignored");
}

#[test]
fn text_entry_enforces_the_64_kib_per_text_cap() {
    let at_cap = ShelfEntry::text("x".repeat(SHELF_TEXT_MAX_BYTES)).expect("at cap");
    assert_eq!(
        at_cap.text_contents().map(str::len),
        Some(SHELF_TEXT_MAX_BYTES)
    );

    assert!(
        ShelfEntry::text("x".repeat(SHELF_TEXT_MAX_BYTES + 1)).is_none(),
        "text over 64 KiB must be rejected whole rather than truncated"
    );
}

#[test]
fn legacy_file_only_shelf_json_loads_as_file_entries_and_text_json_round_trips() {
    let tmp = TempDir::new("migrate");
    let store_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&store_path);

    let legacy = r#"{
      "version": 1,
      "items": [
        {
          "id": "0123456789abcdef",
          "display_name": "Report.pdf",
          "path": "/Users/tester/Desktop/Report.pdf",
          "bookmark_b64": "Ym0=",
          "file_size": 1234,
          "category": "document",
          "extension": "pdf",
          "is_dir": false,
          "added_epoch_secs": 7
        }
      ]
    }"#;
    fs::write(&store_path, legacy).expect("write legacy shelf json");

    let loaded = store.load().expect("legacy shelf loads");
    assert_eq!(loaded.len(), 1);
    let ShelfEntry::File(file) = &loaded[0] else {
        panic!("legacy file-only JSON must load as ShelfEntry::File");
    };
    assert_eq!(file.id, "0123456789abcdef");
    assert_eq!(file.display_name, "Report.pdf");
    assert_eq!(file.path, PathBuf::from("/Users/tester/Desktop/Report.pdf"));
    assert_eq!(file.bookmark_bytes().as_deref(), Some(b"bm".as_slice()));
    assert_eq!(file.category, ShelfFileCategory::Document);

    // A text entry round-trips through shelf.json without a path or bookmark fields.
    let text = ShelfEntry::text("Line one\nLine two").expect("text");
    store.save(std::slice::from_ref(&text)).expect("save text");
    let raw = fs::read_to_string(&store_path).expect("read text json");
    assert!(raw.contains("\"text\""));
    assert!(!raw.contains("\"path\""));
    let reloaded = store.load().expect("text shelf loads");
    assert_eq!(reloaded, vec![text.clone()]);

    // Mixed file + text shelf round-trips exactly.
    let file = ShelfEntry::from_path_with_meta("/Users/tester/Desktop/Mixed.txt", 12, false, None);
    let mixed = vec![text, file];
    store.save(&mixed).expect("save mixed shelf");
    assert_eq!(store.load().expect("mixed shelf loads"), mixed);
}

#[test]
fn startup_validation_skips_text_bookmarks_prunes_oversize_and_enforces_caps_and_budget() {
    let tmp = TempDir::new("caps");
    let store_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&store_path);

    let file = ShelfEntry::from_path("/Users/tester/Desktop/Keep.pdf");
    let text = ShelfEntry::text("kept text").expect("text");
    let oversized = ShelfEntry::Text(ShelfText {
        id: "oversized".into(),
        display_name: "oversized".into(),
        text: "x".repeat(SHELF_TEXT_MAX_BYTES + 1),
        char_count: SHELF_TEXT_MAX_BYTES + 1,
        added_epoch_secs: 0,
    });
    let duplicate = ShelfEntry::text("kept text").expect("duplicate text");

    store
        .save(&[file, text, oversized, duplicate])
        .expect("save validation shelf");

    let mut validated_files = 0usize;
    let validated = store.load_and_validate(|file: &ShelfFile| {
        validated_files += 1;
        BookmarkValidation::Valid {
            resolved_path: file.path.clone(),
            file_size: 12,
            is_dir: false,
        }
    });
    assert_eq!(
        validated_files, 1,
        "text entries must skip bookmark validation"
    );
    assert_eq!(
        validated.items.len(),
        2,
        "oversize and duplicate text pruned"
    );
    assert!(validated.items.iter().any(ShelfEntry::is_text));
    assert!(validated.items.iter().any(ShelfEntry::is_file));
    assert!(validated.dirty);

    // Persisted shelf over the 16-item cap is truncated on load.
    let many: Vec<ShelfEntry> = (0..SHELF_MAX_ITEMS + 3)
        .map(|i| ShelfEntry::from_path(format!("/Users/tester/Files/doc-{i:02}.pdf")))
        .collect();
    store.save(&many).expect("save oversize shelf");
    let capped = store.load_and_validate(|file: &ShelfFile| BookmarkValidation::Valid {
        resolved_path: file.path.clone(),
        file_size: 1,
        is_dir: false,
    });
    assert_eq!(capped.items.len(), SHELF_MAX_ITEMS);
    assert!(capped.dirty);

    // A loaded shelf over the total text budget keeps only the newest (front) text entries.
    let texts: Vec<ShelfEntry> = (0..5)
        .map(|i| {
            let text = format!("{i}{}", "x".repeat(SHELF_TEXT_MAX_BYTES - 1));
            ShelfEntry::Text(ShelfText {
                id: format!("big-{i}"),
                display_name: format!("big-{i}"),
                char_count: text.chars().count(),
                text,
                added_epoch_secs: 0,
            })
        })
        .collect();
    store.save(&texts).expect("save budget shelf");
    let locked =
        store.load_and_validate(|_: &ShelfFile| unreachable!("no files in text-only shelf"));
    assert_eq!(
        locked.items.len(),
        SHELF_TEXT_TOTAL_MAX_BYTES / SHELF_TEXT_MAX_BYTES,
        "total text budget must bound persisted text"
    );
    let total_text: usize = locked.items.iter().map(ShelfEntry::text_bytes).sum();
    assert!(total_text <= SHELF_TEXT_TOTAL_MAX_BYTES);
}

#[test]
fn pasting_text_switches_to_shelf_prepends_selects_highlights_saves_and_skips_thumbnails() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    let existing = ShelfEntry::from_path("/Users/tester/Desktop/Existing.pdf");
    let existing_id = existing.id().to_string();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![existing]));
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["buy milk\nand eggs".into()],
    });

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    let items = session.machine().shelf().items();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].display_name(), "buy milk");
    assert!(items[0].is_text());
    assert_eq!(items[1].id(), existing_id);
    assert_eq!(session.machine().shelf().page(), 0);

    let pasted_id = items[0].id().to_string();
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(pasted_id.as_str())
    );
    assert!(session.machine().shelf().is_highlighted(&pasted_id));
    assert!(!session.machine().shelf().is_highlighted(&existing_id));

    assert!(
        session
            .platform()
            .saved_shelf_snapshots()
            .last()
            .is_some_and(|saved| saved.len() == 2 && saved[0].is_text())
    );
    assert!(
        !session
            .platform()
            .commands()
            .iter()
            .any(|command| match command {
                PlatformCommand::PrepareShelfItem { id, .. }
                | PlatformCommand::RequestShelfThumbnail { id, .. } => id == &pasted_id,
                _ => false,
            }),
        "text items must never request file preparation or thumbnails"
    );

    // Deep Dormant trims only thumbnails; text items and their selection survive intact.
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.machine().shelf().items().len(), 2);
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(pasted_id.as_str())
    );
    assert_eq!(session.machine().shelf().thumbnail_cache_bytes(), 0);
}

#[test]
fn text_paste_deduplicates_exact_content_and_enforces_item_and_text_budgets() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));

    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["same".into(), "same".into()],
    });
    assert_eq!(
        session.machine().shelf().items().len(),
        1,
        "exact duplicate text pastes collapse to one item"
    );

    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["same".into()],
    });
    assert_eq!(session.machine().shelf().items().len(), 1);

    // Fill the shelf: 15 files + 3 pasted texts must clamp to the 16-item cap.
    let files: Vec<ShelfEntry> = (0..15)
        .map(|i| ShelfEntry::from_path(format!("/Users/tester/Files/f-{i:02}.txt")))
        .collect();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(files));
    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["alpha".into(), "bravo".into(), "charlie".into()],
    });
    assert_eq!(session.machine().shelf().items().len(), SHELF_MAX_ITEMS);
    assert_eq!(session.machine().shelf().items()[0].display_name(), "alpha");
    assert_eq!(session.machine().shelf().page(), 0);

    // Five maximum-size texts from an empty shelf retain only the first four within 256 KiB.
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    let big_texts: Vec<String> = (0..5)
        .map(|i| format!("{i}{}", "x".repeat(SHELF_TEXT_MAX_BYTES - 1)))
        .collect();
    session.dispatch(PlatformEvent::ShelfTextsPasted { texts: big_texts });
    assert_eq!(
        session.machine().shelf().items().len(),
        SHELF_TEXT_TOTAL_MAX_BYTES / SHELF_TEXT_MAX_BYTES
    );
    assert_eq!(
        session.machine().shelf().total_text_bytes(),
        SHELF_TEXT_TOTAL_MAX_BYTES
    );
    assert_eq!(
        session.machine().shelf().items()[0]
            .display_name()
            .chars()
            .count(),
        48
    );
    assert!(
        session.machine().shelf().items()[0]
            .display_name()
            .ends_with('…')
    );
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(session.machine().shelf().items()[0].id())
    );

    // An oversized paste is rejected whole and leaves the shelf unchanged.
    let before = session.machine().shelf().items().len();
    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["y".repeat(SHELF_TEXT_MAX_BYTES + 1)],
    });
    assert_eq!(session.machine().shelf().items().len(), before);

    // A paste with nothing stageable is a true no-op: it must not open the shelf or switch tabs.
    let mut rejected = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    let rejected_tab = rejected.machine().active_tab();
    rejected.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["z".repeat(SHELF_TEXT_MAX_BYTES + 1), String::new()],
    });
    assert_eq!(rejected.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(rejected.machine().active_tab(), rejected_tab);
    assert!(rejected.machine().shelf().is_empty());

    // Exact content dedupe remains content-based even when ids were persisted externally.
    let mut duplicate_session =
        NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    duplicate_session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["persisted".into()],
    });
    duplicate_session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![ShelfEntry::Text(
        ShelfText {
            id: "different-id".into(),
            display_name: "persisted".into(),
            text: "persisted".into(),
            char_count: 9,
            added_epoch_secs: 0,
        },
    )]));
    assert_eq!(duplicate_session.machine().shelf().items().len(), 1);
}

#[test]
fn shelf_tab_activation_selects_first_item_and_selection_survives_item_removal() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    let a = ShelfEntry::from_path("/Users/tester/Desktop/A.pdf");
    let b = ShelfEntry::from_path("/Users/tester/Desktop/B.pdf");
    let a_id = a.id().to_string();
    let b_id = b.id().to_string();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![a, b]));

    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(a_id.as_str()),
        "switching to the Shelf tab selects the first item for keyboard mode"
    );

    session.dispatch(PlatformEvent::SelectShelfItem { id: b_id.clone() });
    assert_eq!(session.machine().shelf().selected_id(), Some(b_id.as_str()));

    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["snippet".into()],
    });
    let text_id = session.machine().shelf().items()[0].id().to_string();
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(text_id.as_str())
    );
    assert!(session.machine().shelf().is_highlighted(&text_id));

    session.dispatch(PlatformEvent::SelectShelfItem { id: a_id.clone() });
    assert_eq!(session.machine().shelf().selected_id(), Some(a_id.as_str()));
    assert!(
        !session.machine().shelf().is_highlighted(&text_id),
        "selecting a row clears the transient paste highlight"
    );

    // Removing the selected item hands selection to a live neighbor.
    session.dispatch(PlatformEvent::RemoveShelfItem { id: a_id });
    let selected = session
        .machine()
        .shelf()
        .selected_id()
        .expect("selection must remain valid after removal");
    assert!(
        session
            .machine()
            .shelf()
            .items()
            .iter()
            .any(|item| item.id() == selected)
    );

    // A tab switch keeps an existing valid selection instead of resetting it.
    let selected = session.machine().shelf().selected_id().map(str::to_owned);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    assert_eq!(session.machine().shelf().selected_id(), selected.as_deref());
}

#[test]
fn pasteboard_utf8_text_is_bounded_to_64_kib_and_never_truncated() {
    let exact = "x".repeat(SHELF_TEXT_MAX_BYTES);
    assert_eq!(
        decode_shelf_text_utf8(exact.as_bytes()).as_deref(),
        Some(exact.as_str()),
        "a snippet exactly at 64 KiB is accepted whole"
    );
    assert_eq!(
        decode_shelf_text_utf8(b""),
        None,
        "empty text is not a snippet"
    );
    assert_eq!(
        decode_shelf_text_utf8("x".repeat(SHELF_TEXT_MAX_BYTES + 1).as_bytes()),
        None,
        "over-cap pasteboard text is rejected whole, never truncated"
    );
    assert_eq!(
        decode_shelf_text_utf8(&[0x66, 0x80, 0x67]),
        None,
        "non-UTF-8 pasteboard data is refused"
    );
    assert_eq!(
        decode_shelf_text_utf8("line one\nline two\n— café 🎛".as_bytes()).as_deref(),
        Some("line one\nline two\n— café 🎛"),
        "multi-line unicode text stays exact"
    );
    assert!(shelf_text_fits(&exact));
    assert!(!shelf_text_fits(""));
    assert!(!shelf_text_fits(&"x".repeat(SHELF_TEXT_MAX_BYTES + 1)));
}

#[test]
fn cmd_v_requests_a_shelf_pasteboard_read_only_in_the_open_shelf_keyboard_mode() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));

    // Hidden: there is no keyboard mode, so a stray request cannot read or reveal the Shelf.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteRequested);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "a hidden shelf must not read the pasteboard"
    );
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // Home is mouse-only: even with the notch open, Cmd+V belongs to the app underneath.
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteRequested);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "only the Shelf keyboard mode may read the pasteboard"
    );

    // The Shelf tab requests the keys; Cmd+V hands the read to the platform adapter.
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteRequested);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "Cmd+V in the open Shelf must request a text pasteboard read"
    );
}

#[test]
fn cmd_c_writes_only_the_selected_text_snippet_to_the_general_pasteboard() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    let file = ShelfEntry::from_path("/Users/tester/Desktop/Report.pdf");
    let file_id = file.id().to_string();
    let text = "line one\nline two\n";
    let snippet = ShelfEntry::text(text).expect("text");
    let text_id = snippet.id().to_string();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![file, snippet]));

    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::SelectShelfItem {
        id: text_id.clone(),
    });
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfCopyRequested);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::WritePasteboardSelection {
            items: vec![ShelfClipboardItem::Text(text.to_string())],
        }],
        "Cmd+C must copy the exact selected snippet in one selection write"
    );
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(text_id.as_str()),
        "copying must not change the selection"
    );

    // A selected file must never be written as a bare path string; #50 uses real file URLs.
    session.dispatch(PlatformEvent::SelectShelfItem { id: file_id });
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfCopyRequested);
    assert!(
        session.platform().commands().iter().any(|command| matches!(
            command,
            PlatformCommand::WritePasteboardSelection { items }
                if matches!(items.as_slice(), [ShelfClipboardItem::File(_)])
        )),
        "a file copy must carry a file URL, never only a text snippet"
    );

    // Hidden/Home remain mouse-only; their keys never reach the Shelf.
    session.dispatch(PlatformEvent::ForceDeepDormant);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfCopyRequested);
    assert!(
        !session
            .platform()
            .commands()
            .iter()
            .any(|command| matches!(command, PlatformCommand::WritePasteboardSelection { .. })),
        "a hidden shelf must not write to the pasteboard"
    );
}

#[test]
fn selecting_a_shelf_row_is_an_explicit_keyboard_gesture_only_while_open() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    let a = ShelfEntry::from_path("/Users/tester/Desktop/A.pdf");
    let b = ShelfEntry::from_path("/Users/tester/Desktop/B.pdf");
    let a_id = a.id().to_string();
    let b_id = b.id().to_string();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![a, b]));

    // A hidden notch cannot take keys, even if a selection event arrives.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::SelectShelfItem { id: a_id.clone() });
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys)
    );

    // Open the Shelf (mouse-only), then a row click enters its explicit keyboard mode.
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::SelectShelfItem { id: b_id.clone() });
    assert_eq!(session.machine().shelf().selected_id(), Some(b_id.as_str()));
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "clicking a Shelf row must take the keys through KeyPolicy::Explicit"
    );

    // Home remains mouse-only: its selection path never requests keys.
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::SelectShelfItem { id: a_id });
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys)
    );
}
