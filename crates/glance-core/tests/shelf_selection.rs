//! Shelf multi-selection contract (`#59`): an ephemeral ordered set with an anchor and a lead,
//! driven by plain, Cmd-, and Shift-clicks, pruned when its entries disappear, and never
//! persisted. Paste highlights stay a separate, transient set.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, ShelfClipboardItem};
use glance_core::share::ShareFileSpec;
use glance_core::shelf::ShelfEntry;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-selection-{}-{tag}-{id}",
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
        uuid: "MBP-SHELF-SELECTION-UUID".into(),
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

fn five_items() -> (Vec<ShelfEntry>, Vec<String>) {
    let entries: Vec<ShelfEntry> = ["A", "B", "C", "D", "E"]
        .into_iter()
        .map(|name| ShelfEntry::from_path(format!("/Users/tester/Desktop/{name}.pdf")))
        .collect();
    let ids = entries.iter().map(|entry| entry.id().to_string()).collect();
    (entries, ids)
}

fn open_shelf(items: Vec<ShelfEntry>) -> NotchSession<FakePlatform> {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::ShelfItemsLoaded(items));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session
}

fn selected(session: &NotchSession<FakePlatform>) -> Vec<String> {
    session.machine().shelf().selected_ids().to_vec()
}

fn anchor(session: &NotchSession<FakePlatform>) -> Option<String> {
    session
        .machine()
        .shelf()
        .selection_anchor()
        .map(str::to_owned)
}

#[test]
fn plain_cmd_and_shift_clicks_replace_toggle_and_extend_from_the_anchor() {
    let (items, ids) = five_items();
    let [a, b, c, d, e] = [
        ids[0].clone(),
        ids[1].clone(),
        ids[2].clone(),
        ids[3].clone(),
        ids[4].clone(),
    ];
    let mut session = open_shelf(items);

    // Activating the Shelf selects the first entry for keyboard mode.
    assert_eq!(selected(&session), std::slice::from_ref(&a));
    assert_eq!(anchor(&session), Some(a.clone()));

    // A plain click replaces the selection and moves the anchor.
    session.dispatch(PlatformEvent::SelectShelfItem { id: c.clone() });
    assert_eq!(selected(&session), std::slice::from_ref(&c));
    assert_eq!(anchor(&session), Some(c.clone()));
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(c.as_str()),
        "the lead is the last clicked entry"
    );

    // Cmd-click adds without replacing, and moves the anchor to the clicked entry.
    session.dispatch(PlatformEvent::ToggleShelfSelection { id: e.clone() });
    assert_eq!(selected(&session), [c.clone(), e.clone()], "visual order");
    assert_eq!(anchor(&session), Some(e.clone()));

    // Shift-click extends from the anchor, replacing the previous selection.
    session.dispatch(PlatformEvent::ExtendShelfSelection { id: b.clone() });
    assert_eq!(
        selected(&session),
        [b.clone(), c.clone(), d.clone(), e.clone()]
    );
    assert_eq!(
        anchor(&session),
        Some(e.clone()),
        "Shift-click keeps the same anchor"
    );
    assert_eq!(session.machine().shelf().selected_id(), Some(b.as_str()));

    // Another Shift-click extends from the same anchor, not cumulatively.
    session.dispatch(PlatformEvent::ExtendShelfSelection { id: d.clone() });
    assert_eq!(selected(&session), [d.clone(), e.clone()]);
    assert_eq!(anchor(&session), Some(e.clone()));

    // Cmd-click toggles a selected entry off; the lead falls back to a live selected entry.
    session.dispatch(PlatformEvent::ToggleShelfSelection { id: d.clone() });
    assert_eq!(selected(&session), std::slice::from_ref(&e));
    assert_eq!(
        anchor(&session),
        Some(d.clone()),
        "the clicked entry becomes the anchor even when toggled off"
    );
    assert_eq!(session.machine().shelf().selected_id(), Some(e.as_str()));

    // Cmd-click adds again, in visual order.
    session.dispatch(PlatformEvent::ToggleShelfSelection { id: d.clone() });
    assert_eq!(selected(&session), [d.clone(), e]);
    assert_eq!(session.machine().shelf().selected_id(), Some(d.as_str()));

    // Unknown ids are ignored.
    session.dispatch(PlatformEvent::ToggleShelfSelection {
        id: "missing".into(),
    });
    session.dispatch(PlatformEvent::ExtendShelfSelection {
        id: "missing".into(),
    });
    assert_eq!(selected(&session), [ids[3].clone(), ids[4].clone()]);
}

// REG-045: see docs/regressions.md
#[test]
fn pressing_a_selected_tile_keeps_the_selection_and_pressing_an_unselected_one_replaces_it() {
    let (items, ids) = five_items();
    let [a, b, c, _d, _e] = [
        ids[0].clone(),
        ids[1].clone(),
        ids[2].clone(),
        ids[3].clone(),
        ids[4].clone(),
    ];
    let mut session = open_shelf(items);
    session.dispatch(PlatformEvent::SelectShelfItem { id: a.clone() });
    session.dispatch(PlatformEvent::ToggleShelfSelection { id: c.clone() });
    assert_eq!(selected(&session), [a.clone(), c.clone()]);

    // Mouse-down on a tile that is already selected must not collapse the multi-selection:
    // the following drag carries every selected file.
    session.dispatch(PlatformEvent::PressShelfItem { id: a });
    assert_eq!(selected(&session), [ids[0].clone(), c.clone()]);

    // Mouse-down on an unselected tile selects just that tile before its drag starts.
    session.dispatch(PlatformEvent::PressShelfItem { id: b.clone() });
    assert_eq!(selected(&session), std::slice::from_ref(&b));
    assert_eq!(
        session.machine().shelf().selection_anchor(),
        Some(b.as_str())
    );
}

#[test]
fn cmd_c_writes_every_selected_file_and_text_in_one_selection_payload() {
    let file_a = ShelfEntry::from_path_with_meta(
        "/Users/tester/Desktop/A.pdf",
        120,
        false,
        Some(b"bookmark-a"),
    );
    let file_a_id = file_a.id().to_string();
    let bookmark_a = file_a.bookmark_b64().map(str::to_owned);
    let text = "exact snippet\nsecond line";
    let snippet = ShelfEntry::text(text).expect("text");
    let snippet_id = snippet.id().to_string();
    let file_c = ShelfEntry::from_path("/Users/tester/Desktop/C.pdf");
    let file_c_id = file_c.id().to_string();

    let mut session = open_shelf(vec![file_a, snippet, file_c]);
    session.dispatch(PlatformEvent::ToggleShelfSelection {
        id: snippet_id.clone(),
    });
    session.dispatch(PlatformEvent::ToggleShelfSelection {
        id: file_c_id.clone(),
    });
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ShelfCopyRequested);

    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::WritePasteboardSelection {
            items: vec![
                ShelfClipboardItem::File(ShareFileSpec {
                    path: std::path::PathBuf::from("/Users/tester/Desktop/A.pdf"),
                    bookmark_b64: bookmark_a,
                }),
                ShelfClipboardItem::Text(text.to_string()),
                ShelfClipboardItem::File(ShareFileSpec {
                    path: std::path::PathBuf::from("/Users/tester/Desktop/C.pdf"),
                    bookmark_b64: None,
                }),
            ],
        }],
        "Cmd+C must hand the whole selection to one pasteboard write, in visual order"
    );
    assert_eq!(
        session.machine().shelf().selected_ids(),
        [file_a_id.as_str(), snippet_id.as_str(), file_c_id.as_str()],
        "copying never changes the selection"
    );
}

#[test]
fn selection_is_pruned_after_paste_and_removal_and_highlights_stay_separate() {
    let (items, ids) = five_items();
    let [a, b, c, _d, _e] = [
        ids[0].clone(),
        ids[1].clone(),
        ids[2].clone(),
        ids[3].clone(),
        ids[4].clone(),
    ];
    let mut session = open_shelf(items);

    session.dispatch(PlatformEvent::SelectShelfItem { id: a.clone() });
    session.dispatch(PlatformEvent::ToggleShelfSelection { id: c.clone() });
    assert_eq!(selected(&session), [a.clone(), c.clone()]);

    // Pasting replaces the selection with the new item and highlights it; the highlight is a
    // separate set and does not survive the next selection click.
    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["fresh snippet".into()],
    });
    let pasted = session.machine().shelf().items()[0].id().to_string();
    assert_eq!(selected(&session), std::slice::from_ref(&pasted));
    assert!(session.machine().shelf().is_highlighted(&pasted));
    assert_eq!(session.machine().shelf().highlighted_count(), 1);

    session.dispatch(PlatformEvent::ToggleShelfSelection { id: b.clone() });
    assert_eq!(selected(&session), [pasted.clone(), b.clone()]);
    assert_eq!(
        session.machine().shelf().highlighted_count(),
        0,
        "selecting clears the transient paste highlight, not the selection"
    );

    // Removing one selected entry prunes it and keeps the rest selected.
    session.dispatch(PlatformEvent::RemoveShelfItem { id: pasted });
    assert_eq!(selected(&session), std::slice::from_ref(&b));
    assert!(
        session
            .machine()
            .shelf()
            .selected_ids()
            .iter()
            .all(|id| session
                .machine()
                .shelf()
                .items()
                .iter()
                .any(|item| item.id() == id)),
        "every selected id must reference a live entry"
    );

    // A background invalidation of the selected entry hands the selection to a live neighbor.
    session.dispatch(PlatformEvent::ShelfItemInvalidated { id: b.clone() });
    let remaining = selected(&session);
    assert_eq!(remaining.len(), 1);
    assert!(
        session
            .machine()
            .shelf()
            .items()
            .iter()
            .any(|item| item.id() == remaining[0])
    );
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(remaining[0].as_str())
    );

    // Re-pasting the same text is a no-op and never disturbs a valid selection.
    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["already staged".into()],
    });
    let staged = session.machine().shelf().items()[0].id().to_string();
    session.dispatch(PlatformEvent::ShelfTextsPasted {
        texts: vec!["already staged".into()],
    });
    assert_eq!(selected(&session), [staged]);
}

#[test]
fn copy_uses_the_friendly_outgoing_path_for_a_pasted_image() {
    let tmp = TempDir::new("outgoing");
    let stored = tmp.file("content-hash.png", b"png");
    let friendly = tmp.file("Pasted Image.png", b"png");
    let mut image = ShelfEntry::from_path(&stored);
    image.as_file_mut().expect("file entry").export_path = Some(friendly.clone());
    let image_id = image.id().to_string();
    let other = ShelfEntry::from_path(tmp.file("Report.pdf", b"pdf"));
    let other_id = other.id().to_string();
    let mut session = open_shelf(vec![image, other]);
    session.dispatch(PlatformEvent::ToggleShelfSelection { id: other_id });
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ShelfCopyRequested);

    let items = session
        .platform()
        .commands()
        .iter()
        .find_map(|command| match command {
            PlatformCommand::WritePasteboardSelection { items } => Some(items.clone()),
            _ => None,
        })
        .expect("selection copy");
    assert_eq!(
        items,
        [
            ShelfClipboardItem::File(ShareFileSpec {
                path: friendly,
                bookmark_b64: None,
            }),
            ShelfClipboardItem::File(ShareFileSpec {
                path: tmp.0.join("Report.pdf"),
                bookmark_b64: None,
            }),
        ],
        "copy exposes the friendly hard link, not the content-addressed cache path"
    );
    assert!(
        session.machine().shelf().selected_ids().contains(&image_id),
        "copying keeps the image selected"
    );
}

#[test]
fn deleting_the_selection_removes_every_selected_entry_in_one_save_and_keeps_source_files() {
    let tmp = TempDir::new("delete");
    let path_a = tmp.file("A.pdf", b"alpha");
    let path_b = tmp.file("B.pdf", b"beta");
    let path_c = tmp.file("C.pdf", b"gamma");
    let a = ShelfEntry::from_path(&path_a);
    let b = ShelfEntry::from_path(&path_b);
    let c = ShelfEntry::from_path(&path_c);
    let [_a_id, b_id, c_id] = [&a, &b, &c].map(|entry| entry.id().to_string());

    let mut session = open_shelf(vec![a, b, c]);
    session.dispatch(PlatformEvent::ToggleShelfSelection { id: c_id.clone() });
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::RemoveShelfSelection);

    assert_eq!(
        session
            .machine()
            .shelf()
            .items()
            .iter()
            .map(ShelfEntry::id)
            .collect::<Vec<_>>(),
        [b_id.as_str()],
        "one pass removes every selected entry"
    );
    let saves: Vec<_> = session
        .platform()
        .commands()
        .iter()
        .filter_map(|command| match command {
            PlatformCommand::SaveShelf(items) => Some(items.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(saves.len(), 1, "the whole removal is exactly one save");
    assert_eq!(saves[0], session.machine().shelf().items());
    assert_eq!(
        session.machine().shelf().selected_ids(),
        std::slice::from_ref(&b_id),
        "the neighbouring entry becomes selected"
    );
    assert!(
        path_a.exists() && path_b.exists() && path_c.exists(),
        "removing Shelf entries must never touch the original files"
    );

    // Deleting the last remaining entry leaves an empty Shelf with no selection.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::RemoveShelfSelection);
    assert!(session.machine().shelf().is_empty());
    assert!(session.machine().shelf().selected_ids().is_empty());
    assert_eq!(
        session
            .platform()
            .commands()
            .iter()
            .filter(|command| matches!(command, PlatformCommand::SaveShelf(_)))
            .count(),
        1,
        "an empty shelf is saved once"
    );
    assert!(path_a.exists() && path_b.exists() && path_c.exists());
}

#[test]
fn deleting_the_middle_entry_selects_the_next_one_and_the_last_entry_selects_the_previous() {
    let tmp = TempDir::new("delete-neighbour");
    let a = ShelfEntry::from_path(tmp.file("A.pdf", b"alpha"));
    let b = ShelfEntry::from_path(tmp.file("B.pdf", b"beta"));
    let c = ShelfEntry::from_path(tmp.file("C.pdf", b"gamma"));
    let [a_id, b_id, c_id] = [&a, &b, &c].map(|entry| entry.id().to_string());
    let mut session = open_shelf(vec![a, b, c]);

    session.dispatch(PlatformEvent::SelectShelfItem { id: b_id });
    session.dispatch(PlatformEvent::RemoveShelfSelection);
    assert_eq!(
        session
            .machine()
            .shelf()
            .items()
            .iter()
            .map(ShelfEntry::id)
            .collect::<Vec<_>>(),
        [a_id.as_str(), c_id.as_str()]
    );
    assert_eq!(
        session.machine().shelf().selected_ids(),
        std::slice::from_ref(&c_id),
        "the item after the removed slot takes the selection"
    );

    session.dispatch(PlatformEvent::RemoveShelfSelection);
    assert_eq!(
        session.machine().shelf().selected_ids(),
        std::slice::from_ref(&a_id),
        "deleting the last entry selects the previous one"
    );
}

#[test]
fn selection_is_ephemeral_and_never_persisted_with_the_shelf() {
    let (items, ids) = five_items();
    let mut session = open_shelf(items.clone());
    session.dispatch(PlatformEvent::ToggleShelfSelection { id: ids[2].clone() });
    assert_eq!(selected(&session).len(), 2);

    // Clicking entries emits no save: the persisted shelf payload has no selection channel,
    // and a selection alone never asks the platform to write anything.
    assert!(
        !session.platform().commands().iter().any(|command| matches!(
            command,
            glance_core::platform::PlatformCommand::SaveShelf(_)
        )),
        "ephemeral selection must never trigger a shelf save"
    );

    // A fresh launch that loads the same shelf starts with nothing selected until the Shelf
    // tab is activated (which selects the first entry for keyboard mode).
    let mut restarted = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    restarted.dispatch(PlatformEvent::ShelfItemsLoaded(items));
    assert!(selected(&restarted).is_empty());
    assert!(restarted.machine().shelf().selected_id().is_none());
    restarted.dispatch(PlatformEvent::ToggleNotch);
    restarted.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    assert_eq!(selected(&restarted), std::slice::from_ref(&ids[0]));
}
