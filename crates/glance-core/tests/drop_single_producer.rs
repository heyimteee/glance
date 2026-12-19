//! #137 one drag-in destination and one drop-hover producer: only one destination may
//! register, core resets advance the drop epoch so stale hover updates are rejected, and the
//! shipping drag-in lifecycle is exercised end to end through the machine seam.

use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::drop::{DragDestinationRegistry, DropState, DropTarget, DropZone};
use glance_core::machine::{NotchConfig, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};

fn mbp_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "DROP-SINGLE-PRODUCER-UUID".into(),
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
fn only_one_drag_destination_can_be_registered_at_a_time() {
    let registry = DragDestinationRegistry::new();
    assert_eq!(registry.registered_count(), 0);
    assert_eq!(registry.registered_owner(), None);

    let guard = registry
        .register("GlanceOverlayDropView")
        .expect("the first destination registers");
    assert_eq!(registry.registered_count(), 1);
    assert_eq!(
        registry.registered_owner().as_deref(),
        Some("GlanceOverlayDropView")
    );

    let conflict = registry
        .register("winit.WindowDelegate")
        .expect_err("a second destination must be rejected");
    assert_eq!(conflict.current_owner, "GlanceOverlayDropView");
    assert_eq!(
        registry.registered_count(),
        1,
        "a rejected registration never doubles the destination"
    );

    drop(guard);
    assert_eq!(registry.registered_count(), 0);
    let replacement = registry
        .register("GlanceOverlayDropView")
        .expect("registration works again after the destination is removed");
    assert_eq!(registry.registered_count(), 1);
    drop(replacement);
}

#[test]
fn stale_epoch_hover_updates_are_rejected_after_a_core_reset() {
    let mut drop = DropState::new();
    assert_eq!(drop.drop_epoch(), 0);
    let shelf_hover = DropTarget {
        active: true,
        zone: Some(DropZone::Shelf),
    };

    assert!(
        drop.apply_at_epoch(shelf_hover, drop.drop_epoch()),
        "a hover update carrying the current epoch applies"
    );
    assert!(drop.is_shelf_highlighted());
    let stale_epoch = drop.drop_epoch();

    // A core reset clears the highlight and advances the epoch.
    assert!(drop.clear());
    assert!(drop.drop_epoch() > stale_epoch);
    assert!(!drop.is_active());
    assert!(!drop.is_shelf_highlighted());

    // A queued hover update from the old epoch cannot re-light the highlight.
    assert!(
        !drop.apply_at_epoch(shelf_hover, stale_epoch),
        "stale-epoch hover must be rejected"
    );
    assert!(!drop.is_active());
    assert!(!drop.is_shelf_highlighted());

    // The view observes the new epoch and the next update is accepted.
    assert!(drop.apply_at_epoch(shelf_hover, drop.drop_epoch()));
    assert!(drop.is_shelf_highlighted());
}

#[test]
fn core_resets_bump_the_machine_drop_epoch_and_clear_the_highlight() {
    let mut session = start_session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::Shelf),
    });
    assert!(session.machine().drop().is_shelf_highlighted());
    let before = session.machine().drop().drop_epoch();

    session.dispatch(PlatformEvent::EscapePressed);
    let after = session.machine().drop().drop_epoch();
    assert!(
        after > before,
        "a core reset advances the drop epoch ({before} -> {after})"
    );
    assert!(!session.machine().drop().is_active());
    assert!(!session.machine().drop().is_shelf_highlighted());
}

#[test]
fn shipping_drag_in_lifecycle_opens_shelf_highlights_zones_and_stages_once() {
    let mut session = start_session();
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DragEnteredNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    assert!(session.machine().drop().is_active());
    assert_eq!(session.machine().drop().zone(), None);
    assert!(!session.machine().drop().is_shelf_highlighted());

    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::Shelf),
    });
    assert!(session.machine().drop().is_shelf_highlighted());
    assert!(!session.machine().drop().is_airdrop_highlighted());

    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::AirDrop),
    });
    assert!(session.machine().drop().is_airdrop_highlighted());
    assert!(!session.machine().drop().is_shelf_highlighted());

    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::Shelf),
    });
    assert!(session.machine().drop().is_shelf_highlighted());

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![
            std::path::PathBuf::from("/Users/tester/Desktop/Deck.pdf"),
            std::path::PathBuf::from("/Users/tester/Desktop/Notes.txt"),
        ],
    });
    assert!(!session.machine().drop().is_active());
    assert_eq!(session.machine().shelf().items().len(), 2);
    assert_eq!(
        session
            .platform()
            .commands()
            .iter()
            .filter(|command| matches!(command, PlatformCommand::SaveShelf(_)))
            .count(),
        1,
        "the shipping drag-in drop saves the staged batch once"
    );
    assert_eq!(
        session
            .platform()
            .commands()
            .iter()
            .filter(|command| matches!(command, PlatformCommand::PrepareShelfItem { .. }))
            .count(),
        2
    );
}

#[test]
fn shipping_airdrop_zone_drag_in_shares_without_staging_shelf_items() {
    let mut session = start_session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::AirDrop),
    });
    assert!(session.machine().drop().is_airdrop_highlighted());
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![std::path::PathBuf::from(
            "/Users/tester/Desktop/Send Me.pdf",
        )],
    });

    assert!(!session.machine().drop().is_active());
    assert!(session.machine().shelf().is_empty());
    assert!(
        session
            .platform()
            .commands()
            .iter()
            .any(|command| matches!(command, PlatformCommand::ShareItems { .. })),
        "the AirDrop-zone drag-in shares through the native share command"
    );
    assert!(
        !session.platform().commands().iter().any(|command| matches!(
            command,
            PlatformCommand::SaveShelf(_) | PlatformCommand::PrepareShelfItem { .. }
        )),
        "an AirDrop-zone drop never stages Shelf items"
    );
}
