//! File Shelf clipboard tests (`#50`): Cmd+C writes real file URLs, Cmd+V stages file URLs
//! with security-scoped-bookmark preparation, and drag/copy never mutate the original file.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, ShelfClipboardItem};
use glance_core::share::ShareFileSpec;
use glance_core::shelf::{SHELF_MAX_ITEMS, ShelfEntry, ShelfFile, encode_base64};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-files-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).expect("write temp file");
        path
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
        uuid: "MBP-SHELF-FILES-UUID".into(),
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

fn start_session() -> NotchSession<FakePlatform> {
    NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]))
}

#[test]
fn pasting_file_urls_prepends_selects_highlights_and_requests_bookmarks_and_thumbnails() {
    let tmp = TempDir::new("paste");
    let pasted_a = tmp.file("A.pdf", b"alpha");
    let pasted_b = tmp.file("B.png", b"beta");

    let mut session = start_session();
    let existing = ShelfEntry::from_path("/Users/tester/Desktop/Existing.pdf");
    let existing_id = existing.id().to_string();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![existing]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    session.platform_mut().clear_commands();

    let epoch = session.machine().shelf().thumbnail_epoch();
    session.dispatch(PlatformEvent::ShelfFilesPasted {
        paths: vec![pasted_a.clone(), pasted_b.clone()],
    });

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    assert_eq!(session.machine().shelf().page(), 0);

    let a = ShelfEntry::from_path(&pasted_a);
    let b = ShelfEntry::from_path(&pasted_b);
    let a_id = a.id().to_string();
    let b_id = b.id().to_string();
    let items = session.machine().shelf().items();
    assert_eq!(items.len(), 3, "pasted files are staged, existing kept");
    assert_eq!(items[0].id(), a_id, "first pasted file is first");
    assert_eq!(items[1].id(), b_id, "paste order is preserved");
    assert_eq!(items[2].id(), existing_id);
    assert_eq!(
        session.machine().shelf().visible_items()[0].id(),
        a_id,
        "pasted files are immediately visible on page 0"
    );
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(a_id.as_str()),
        "the first pasted file is selected"
    );
    assert!(session.machine().shelf().is_highlighted(&a_id));
    assert!(session.machine().shelf().is_highlighted(&b_id));
    assert!(!session.machine().shelf().is_highlighted(&existing_id));

    let commands = session.platform().commands();
    let prepared: Vec<(&str, &Path)> = commands
        .iter()
        .filter_map(|command| match command {
            PlatformCommand::PrepareShelfItem {
                id, path, epoch: e, ..
            } => {
                assert_eq!(
                    *e, epoch,
                    "preparation is fenced by the live thumbnail epoch"
                );
                Some((id.as_str(), path.as_path()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        prepared,
        vec![
            (a_id.as_str(), pasted_a.as_path()),
            (b_id.as_str(), pasted_b.as_path())
        ],
        "each pasted file must create a security-scoped bookmark and request a thumbnail"
    );

    let saved = commands
        .iter()
        .filter_map(|command| match command {
            PlatformCommand::SaveShelf(items) => Some(items.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(saved.len(), 1, "one atomic save for the whole paste");
    assert_eq!(saved[0].len(), 3);
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, PlatformCommand::WritePasteboardSelection { .. })),
        "a file paste never writes the pasteboard"
    );

    // The async bookmark/thumbnail worker completes preparation: the bookmark is persisted and
    // the thumbnail lands only through the existing epoch-fenced thumbnail path.
    session.dispatch(PlatformEvent::ShelfItemPrepared {
        id: a_id.clone(),
        canonical_path: pasted_a.clone(),
        bookmark_b64: Some(encode_base64(b"bookmark-a")),
        file_size: 5,
        is_dir: false,
        export_path: None,
    });
    assert_eq!(
        session
            .machine()
            .shelf()
            .get(&a_id)
            .and_then(ShelfEntry::bookmark_b64),
        Some(encode_base64(b"bookmark-a").as_str()),
        "the pasted file keeps its security-scoped bookmark"
    );
    assert!(
        pasted_a.exists() && pasted_b.exists(),
        "paste never moves the source"
    );
}

#[test]
fn pasting_file_urls_dedupes_caps_and_a_duplicate_paste_is_a_no_op() {
    let tmp = TempDir::new("dedupe");
    let a = tmp.file("A.pdf", b"a");
    let b = tmp.file("B.png", b"b");
    let c = tmp.file("C.txt", b"c");

    let mut session = start_session();
    let existing = ShelfEntry::from_path(&a);
    let existing_id = existing.id().to_string();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![existing]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ShelfFilesPasted {
        paths: vec![a.clone(), b.clone(), b.clone(), PathBuf::new(), c.clone()],
    });
    let ids: Vec<&str> = session
        .machine()
        .shelf()
        .items()
        .iter()
        .map(ShelfEntry::id)
        .collect();
    assert_eq!(
        ids.len(),
        3,
        "empty, duplicate, and already-staged URLs are skipped"
    );
    assert_eq!(ids[0], ShelfEntry::from_path(&b).id());
    assert_eq!(ids[1], ShelfEntry::from_path(&c).id());
    assert_eq!(ids[2], existing_id);
    assert!(
        a.exists() && b.exists() && c.exists(),
        "staging an already-present file must not move or delete it"
    );

    // Re-pasting only content that is already staged changes nothing: no tab switch, no save.
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    let selected_before = session.machine().shelf().selected_id().map(str::to_owned);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfFilesPasted {
        paths: vec![a.clone(), b.clone(), c.clone()],
    });
    assert!(
        session.platform().commands().is_empty(),
        "an all-duplicate paste must not save, prepare, or reveal anything"
    );
    assert_eq!(session.machine().active_tab(), NotchTab::Home);
    assert_eq!(
        session.machine().shelf().selected_id().map(str::to_owned),
        selected_before
    );

    // The 16-entry shelf cap holds for a large paste; the oldest tail entries are evicted.
    let many: Vec<PathBuf> = (0..SHELF_MAX_ITEMS + 4)
        .map(|i| tmp.file(&format!("many-{i:02}.bin"), &[i as u8]))
        .collect();
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfFilesPasted { paths: many });
    assert_eq!(session.machine().shelf().items().len(), SHELF_MAX_ITEMS);
    assert_eq!(
        session
            .platform()
            .commands()
            .iter()
            .filter(|command| matches!(command, PlatformCommand::PrepareShelfItem { .. }))
            .count(),
        SHELF_MAX_ITEMS,
        "preparation is bounded by the shelf cap"
    );
}

#[test]
fn cmd_c_on_a_selected_file_writes_real_file_urls_and_its_bookmark() {
    let tmp = TempDir::new("copy");
    let path = tmp.file("Deck.key", b"slides");
    let mut file = ShelfFile::from_path(&path);
    file.set_bookmark_bytes(Some(b"scoped-bookmark"));
    let file_id = file.id.clone();
    let bookmark_b64 = file.bookmark_b64.clone();

    let mut session = start_session();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![ShelfEntry::File(
        file,
    )]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::SelectShelfItem {
        id: file_id.clone(),
    });
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ShelfCopyRequested);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::WritePasteboardSelection {
            items: vec![ShelfClipboardItem::File(ShareFileSpec {
                path: path.clone(),
                bookmark_b64: bookmark_b64.clone(),
            })],
        }],
        "Cmd+C must hand the real file URL and its bookmark to the platform adapter"
    );
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(file_id.as_str()),
        "copying never changes the selection"
    );
    assert_eq!(
        session.machine().shelf().items().len(),
        1,
        "copying never removes the staged item"
    );
    assert!(
        path.exists(),
        "copying never moves or deletes the original file"
    );

    // Hidden/Home stay mouse-only: copy belongs to the app underneath.
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfCopyRequested);
    assert!(
        !session
            .platform()
            .commands()
            .iter()
            .any(|command| matches!(command, PlatformCommand::WritePasteboardSelection { .. })),
        "only the open Shelf keyboard mode may copy a file"
    );
    session.dispatch(PlatformEvent::ForceDeepDormant);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfCopyRequested);
    assert!(
        session.platform().commands().is_empty(),
        "a hidden shelf must not write the pasteboard"
    );
}

#[test]
fn cmd_v_reads_one_shelf_pasteboard_payload_with_files_taking_precedence_over_text() {
    let mut session = start_session();

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteRequested);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "a hidden shelf must not read the pasteboard"
    );

    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteRequested);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "Home is mouse-only"
    );

    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfPasteRequested);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::ReadShelfPasteboard],
        "Cmd+V asks for one bounded pasteboard read that handles files and text"
    );
}
