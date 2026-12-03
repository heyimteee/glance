//! Shelf Space Quick Look contract: the core selects one entry for the native preview panel
//! and only resumes the Shelf's explicit keyboard mode while Glance still owns the session.

use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};
use glance_core::shelf::ShelfEntry;

fn mbp_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MBP-SHELF-QUICKLOOK-UUID".into(),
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

fn open_shelf(items: Vec<ShelfEntry>) -> NotchSession<FakePlatform> {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::ShelfItemsLoaded(items));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();
    session
}

fn previewed(session: &NotchSession<FakePlatform>) -> Option<&[ShelfEntry]> {
    session
        .platform()
        .commands()
        .iter()
        .find_map(|command| match command {
            PlatformCommand::PreviewShelfItems { entries } => Some(entries.as_slice()),
            _ => None,
        })
}

#[test]
fn space_previews_the_selected_text_entry_through_the_native_panel() {
    let text = "A snippet staged for Quick Look\nwith a second line";
    let entry = ShelfEntry::text(text).expect("valid text entry");
    let id = entry.id().to_string();
    let mut session = open_shelf(vec![entry.clone()]);

    session.dispatch(PlatformEvent::ShelfQuickLookRequested);

    assert_eq!(
        previewed(&session),
        Some([entry.clone()].as_slice()),
        "Space in the Shelf must hand the exact selected entry to the native preview"
    );
    assert_eq!(
        previewed(&session)
            .and_then(|entries| entries.first())
            .and_then(ShelfEntry::text_contents),
        Some(text)
    );
    assert!(
        session
            .machine()
            .shelf()
            .selected_id()
            .is_some_and(|selected| selected == id),
        "opening Quick Look must not clear the Shelf selection"
    );
    assert!(
        !session.platform().commands().iter().any(|command| matches!(
            command,
            PlatformCommand::PrepareShelfItem { .. }
                | PlatformCommand::RequestShelfThumbnail { .. }
        )),
        "Quick Look must not request file preparation or thumbnail work"
    );
}

#[test]
fn space_previews_the_selected_file_entry_with_its_bookmark() {
    let file = ShelfEntry::from_path_with_meta(
        "/Users/tester/Desktop/Report.pdf",
        128_000,
        false,
        Some(b"bookmark"),
    );
    let mut session = open_shelf(vec![file.clone()]);

    session.dispatch(PlatformEvent::ShelfQuickLookRequested);

    let entries = previewed(&session).expect("file preview command");
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry, &file);
    assert_eq!(entry.path(), file.path());
    assert_eq!(entry.bookmark_b64(), file.bookmark_b64());
}

#[test]
fn space_previews_every_selected_entry_in_visual_order() {
    let file_a = ShelfEntry::from_path_with_meta(
        "/Users/tester/Desktop/A.pdf",
        120,
        false,
        Some(b"bookmark-a"),
    );
    let file_a_id = file_a.id().to_string();
    let text = "second selected entry";
    let snippet = ShelfEntry::text(text).expect("text");
    let snippet_id = snippet.id().to_string();
    let file_c = ShelfEntry::from_path("/Users/tester/Desktop/C.pdf");
    let file_c_id = file_c.id().to_string();
    let mut session = open_shelf(vec![file_a.clone(), snippet.clone(), file_c.clone()]);

    session.dispatch(PlatformEvent::ToggleShelfSelection {
        id: snippet_id.clone(),
    });
    session.dispatch(PlatformEvent::ToggleShelfSelection {
        id: file_c_id.clone(),
    });
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfQuickLookRequested);

    assert_eq!(
        previewed(&session),
        Some([file_a.clone(), snippet.clone(), file_c.clone()].as_slice()),
        "Space must preview the whole selection, in visual order"
    );
    assert_eq!(
        session.machine().shelf().selected_ids(),
        [file_a_id.as_str(), snippet_id.as_str(), file_c_id.as_str()],
        "opening Quick Look never changes the selection"
    );
    assert!(
        !session.platform().commands().iter().any(|command| matches!(
            command,
            PlatformCommand::PrepareShelfItem { .. }
                | PlatformCommand::RequestShelfThumbnail { .. }
        )),
        "Quick Look must not request file preparation or thumbnail work"
    );
}

#[test]
fn quicklook_is_silent_without_a_shelf_selection_or_keyboard_mode() {
    let entry = ShelfEntry::text("snippet").expect("text");
    let mut session = open_shelf(vec![entry]);

    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfQuickLookRequested);
    assert_eq!(previewed(&session), None, "Home must not preview");

    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::ShelfQuickLookRequested);
    assert_eq!(previewed(&session), None, "a hidden notch must not preview");

    // An empty Shelf has no selection to preview.
    let mut empty = open_shelf(Vec::new());
    empty.dispatch(PlatformEvent::ShelfQuickLookRequested);
    assert_eq!(previewed(&empty), None, "an empty Shelf must not preview");
}

#[test]
fn closing_quicklook_restores_keys_only_while_glance_owns_the_keyboard_session() {
    // Expanded Shelf + a live keyboard session: the Shelf keyboard mode comes back.
    let entry = ShelfEntry::text("snippet").expect("text");
    let mut session = open_shelf(vec![entry.clone()]);
    session.dispatch(PlatformEvent::ShelfQuickLookClosed { resume_keys: true });
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "a live keyboard session must give the open Shelf its keys back"
    );

    // The user switched away while Quick Look was open: never steal the keys back.
    let mut session = open_shelf(vec![entry.clone()]);
    session.dispatch(PlatformEvent::ShelfQuickLookClosed { resume_keys: false });
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "a user switch must not request the Shelf keys"
    );

    // Home is mouse-only even after Quick Look closes.
    let mut session = open_shelf(vec![entry.clone()]);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfQuickLookClosed { resume_keys: true });
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "Home must not take the keyboard after Quick Look closes"
    );

    // A collapsed notch must not take the keyboard either.
    let mut session = open_shelf(vec![entry]);
    session.dispatch(PlatformEvent::ToggleNotch);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfQuickLookClosed { resume_keys: true });
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "a hidden notch must stay mouse-only after Quick Look closes"
    );
}
