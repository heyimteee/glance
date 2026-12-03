use std::path::PathBuf;
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::drop::DropZone;
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};
use glance_core::shelf::{
    SHELF_MAX_ITEMS, ShelfEntry, THUMBNAIL_MAX_ENTRIES, THUMBNAIL_MAX_TOTAL_BYTES, ThumbnailImage,
};

fn mbp_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MBP-SHELF-UUID".into(),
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
fn drag_enter_from_deep_dormant_wakes_directly_to_shelf_without_highlighting_until_in_zone() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    let deep_fire = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("deep dormant timer armed");
    session.dispatch(deep_fire);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DragEnteredNotch);

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    assert!(session.machine().drop().is_active());
    assert_eq!(session.machine().drop().zone(), None);
    assert!(
        !session.machine().drop().is_shelf_highlighted(),
        "merely entering the notch must not highlight the File Shelf"
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ShowOverlay)
    );

    // Entering the explicit File Shelf zone highlights only it.
    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::Shelf),
    });
    assert!(session.machine().drop().is_shelf_highlighted());
    assert!(!session.machine().drop().is_airdrop_highlighted());

    // Leaving drag without dropping clears highlight and schedules collapse.
    session.dispatch(PlatformEvent::DragLeftNotch);
    assert!(!session.machine().drop().is_shelf_highlighted());
    assert!(!session.machine().drop().is_active());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_some()
    );
}

#[test]
fn dropping_files_deduplicates_persists_prepares_bookmarks_and_supports_reveal_and_remove() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::DragEnteredNotch);
    session.platform_mut().clear_commands();

    let p1 = PathBuf::from("/Users/tester/Desktop/Proposal.pdf");
    let p2 = PathBuf::from("/Users/tester/Desktop/Design.png");
    let p1_dup = PathBuf::from("/Users/tester/Desktop/./Proposal.pdf");

    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![p1.clone(), p2.clone(), p1_dup],
    });

    assert!(session.machine().drop().zone().is_none());
    assert_eq!(
        session.machine().shelf().items().len(),
        2,
        "duplicate paths in a single drop must be deduplicated"
    );
    assert_eq!(
        session.machine().shelf().items()[0].display_name(),
        "Proposal.pdf"
    );
    assert_eq!(
        session.machine().shelf().items()[1].display_name(),
        "Design.png"
    );

    // Verify SaveShelf + PrepareShelfItem emitted for both new items.
    assert_eq!(session.platform().saved_shelf_snapshots().len(), 1);
    assert_eq!(session.platform().saved_shelf_snapshots()[0].len(), 2);
    let prepare_count = session
        .platform()
        .commands()
        .iter()
        .filter(|c| matches!(c, PlatformCommand::PrepareShelfItem { .. }))
        .count();
    assert_eq!(prepare_count, 2);

    // Dropping an already-staged file does not duplicate or emit redundant PrepareShelfItem.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![p1.clone()],
    });
    assert_eq!(session.machine().shelf().items().len(), 2);
    assert!(
        !session
            .platform()
            .commands()
            .iter()
            .any(|c| matches!(c, PlatformCommand::PrepareShelfItem { .. })),
        "already-staged path should not emit duplicate prepare command"
    );

    // Async bookmark resolution attaches security-scoped bookmark & file size, triggering SaveShelf.
    let id_1 = session.machine().shelf().items()[0].id().to_string();
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfItemPrepared {
        id: id_1.clone(),
        canonical_path: p1.clone(),
        bookmark_b64: Some("Ym9va21hcms=".into()),
        file_size: 42_500,
        is_dir: false,
        export_path: None,
    });
    assert_eq!(
        session.machine().shelf().items()[0].bookmark_b64(),
        Some("Ym9va21hcms=")
    );
    assert_eq!(
        session.machine().shelf().items()[0]
            .as_file()
            .expect("file")
            .file_size,
        42_500
    );
    assert!(
        session
            .platform()
            .commands()
            .iter()
            .any(|c| matches!(c, PlatformCommand::SaveShelf(_)))
    );

    // Reveal in Finder emits RevealShelfItem with stored bookmark.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::RevealShelfItem { id: id_1.clone() });
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RevealShelfItem {
            path: p1,
            bookmark_b64: Some("Ym9va21hcms=".into()),
        }]
    );

    // Removing item deletes it from ShelfState, evicts its thumbnail, and persists updated shelf.
    let epoch = session.machine().shelf().thumbnail_epoch();
    let thumb = ThumbnailImage::try_new(64, 64, vec![255; 64 * 64 * 4]).expect("thumb");
    session.dispatch(PlatformEvent::ShelfThumbnailReady {
        id: id_1.clone(),
        epoch,
        thumbnail: thumb,
    });
    assert_eq!(
        session.machine().shelf().thumbnail_cache_bytes(),
        64 * 64 * 4
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::RemoveShelfItem { id: id_1.clone() });
    assert_eq!(session.machine().shelf().items().len(), 1);
    assert_eq!(
        session.machine().shelf().items()[0].display_name(),
        "Design.png"
    );
    assert_eq!(session.machine().shelf().thumbnail_cache_bytes(), 0);
    assert!(
        session
            .platform()
            .commands()
            .iter()
            .any(|c| matches!(c, PlatformCommand::SaveShelf(items) if items.len() == 1))
    );
}

#[test]
fn deep_dormant_flushes_thumbnail_cache_to_zero_fences_stale_completions_and_reloads_lazily() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));

    // Startup load while dormant must NOT eagerly request any QuickLook thumbnails.
    let loaded_items: Vec<ShelfEntry> = (0..SHELF_MAX_ITEMS)
        .map(|i| ShelfEntry::from_path(format!("/Users/tester/Files/doc-{i:02}.pdf")))
        .collect();
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(loaded_items.clone()));
    assert!(
        !session
            .platform()
            .commands()
            .iter()
            .any(|c| matches!(c, PlatformCommand::RequestShelfThumbnail { .. })),
        "startup load while dormant must never request thumbnails eagerly"
    );

    // Expand onto Shelf -> lazily requests thumbnails for visible page items.
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    let requested = session
        .platform()
        .commands()
        .iter()
        .filter(|c| matches!(c, PlatformCommand::RequestShelfThumbnail { .. }))
        .count();
    assert!(
        requested > 0 && requested <= THUMBNAIL_MAX_ENTRIES,
        "opening Shelf lazily requests visible thumbnails, got {requested}"
    );

    // Fill the 16 shelf slots with thumbnails -> strict 16-entry / 576 KiB cap holds.
    let epoch_before = session.machine().shelf().thumbnail_epoch();
    for item in &loaded_items {
        let thumb = ThumbnailImage::try_new(96, 96, vec![0xAA; 96 * 96 * 4]).expect("96x96");
        session.dispatch(PlatformEvent::ShelfThumbnailReady {
            id: item.id().to_string(),
            epoch: epoch_before,
            thumbnail: thumb,
        });
    }
    assert_eq!(session.machine().shelf().thumbnail_cache_len(), 16);
    assert_eq!(
        session.machine().shelf().thumbnail_cache_bytes(),
        THUMBNAIL_MAX_TOTAL_BYTES
    );

    // Collapse to WarmDormant, then expire DeepDormant timer -> 100% flush!
    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    let deep_fire = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("deep dormant armed");
    session.dispatch(deep_fire);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.machine().shelf().thumbnail_cache_len(), 0);
    assert_eq!(session.machine().shelf().thumbnail_cache_bytes(), 0);
    assert_ne!(
        session.machine().shelf().thumbnail_epoch(),
        epoch_before,
        "DeepDormant flush must advance thumbnail epoch to fence stale async callbacks"
    );

    // A stale thumbnail completion from before DeepDormant must be rejected cleanly!
    let stale_thumb = ThumbnailImage::try_new(64, 64, vec![1; 64 * 64 * 4]).expect("64x64");
    session.dispatch(PlatformEvent::ShelfThumbnailReady {
        id: loaded_items[0].id().to_string(),
        epoch: epoch_before,
        thumbnail: stale_thumb,
    });
    assert_eq!(session.machine().shelf().thumbnail_cache_len(), 0);
    assert_eq!(session.machine().shelf().thumbnail_cache_bytes(), 0);

    // Re-opening Shelf lazily re-requests visible thumbnails with the new epoch.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DragEnteredNotch);
    let new_epoch = session.machine().shelf().thumbnail_epoch();
    let re_requests: Vec<_> = session
        .platform()
        .commands()
        .iter()
        .filter_map(|c| match c {
            PlatformCommand::RequestShelfThumbnail { epoch, .. } => Some(*epoch),
            _ => None,
        })
        .collect();
    assert!(!re_requests.is_empty());
    assert!(re_requests.iter().all(|e| *e == new_epoch));
}

#[test]
fn close_fence_prevents_auto_collapse_while_shelf_context_menu_is_open() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Right-click opens popup menu -> close fence active.
    session.dispatch(PlatformEvent::SetCloseFence { fenced: true });
    assert!(session.machine().is_close_fenced());

    // Moving cursor off the notch onto the native popup menu must NOT schedule collapse.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none(),
        "close fence must suppress HoverLeave auto-collapse while popup menu is open"
    );
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Closing the popup menu clears the fence and resumes collapse cleanly.
    session.dispatch(PlatformEvent::SetCloseFence { fenced: false });
    assert!(!session.machine().is_close_fenced());
    let leave_fire = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("HoverLeave should arm once fence releases while pointer is outside");
    session.dispatch(leave_fire);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn dropping_files_onto_compact_pill_expands_onto_shelf_and_startup_load_merges_without_dropping_new_items()
 {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(session.machine().active_tab(), NotchTab::Home);
    session.platform_mut().clear_commands();

    // Direct file drop while in CompactPill must expand onto Shelf and stage the file.
    let dropped = PathBuf::from("/Users/tester/Desktop/Urgent.pdf");
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![dropped.clone()],
    });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ShowOverlay),
        "dropping onto CompactPill must expand and show expanded overlay"
    );
    assert_eq!(session.machine().shelf().items().len(), 1);
    assert_eq!(
        session.machine().shelf().items()[0].display_name(),
        "Urgent.pdf"
    );

    // If async startup ShelfItemsLoaded lands afterward (including a duplicate of the dropped item),
    // the newly dropped item stays preserved at the front and persisted items merge deduplicated.
    let persisted_old = ShelfEntry::from_path("/Users/tester/Documents/Archive.zip");
    let persisted_dup = ShelfEntry::from_path(&dropped);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![
        persisted_dup,
        persisted_old,
    ]));

    let items = session.machine().shelf().items();
    assert_eq!(
        items.len(),
        2,
        "must merge without losing newly dropped file"
    );
    assert_eq!(items[0].display_name(), "Urgent.pdf");
    assert_eq!(items[1].display_name(), "Archive.zip");
    assert!(
        session
            .platform()
            .commands()
            .iter()
            .any(|c| matches!(c, PlatformCommand::SaveShelf(saved) if saved.len() == 2)),
        "merging startup items behind a newly dropped file must persist the combined shelf"
    );
}
