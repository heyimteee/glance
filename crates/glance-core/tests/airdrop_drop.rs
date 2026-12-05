//! Core AirDrop drop contract (ticket #15): an AirDrop-zone file drop starts the native
//! AirDrop share (anchored to the overlay) without staging Shelf items, expands first when
//! dormant/compact, and fences auto-collapse until the native session resolves.

use std::path::PathBuf;
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::drop::{DropLayout, DropZone};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};
use glance_core::share::{ShareFileSpec, ShareOutcome, ShareTarget};
use glance_core::shelf::ShelfEntry;

fn display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MBP-AIRDROP-DROP-UUID".into(),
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

fn config() -> NotchConfig {
    NotchConfig {
        hover_delay: Duration::from_millis(100),
        leave_delay: Duration::from_millis(120),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    }
}

fn session() -> NotchSession<FakePlatform> {
    NotchSession::start(config(), FakePlatform::new(vec![display()]))
}

fn share_command(session: &NotchSession<FakePlatform>) -> (u64, ShareTarget, Vec<ShareFileSpec>) {
    session
        .platform()
        .commands()
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target,
                items,
                ..
            } => Some((*session_id, *target, items.clone())),
            _ => None,
        })
        .expect("an AirDrop-zone drop must emit ShareItems")
}

#[test]
fn airdrop_drop_starts_an_anchored_airdrop_share_without_staging() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));

    // A pre-staged Shelf item must survive an AirDrop drop untouched.
    let staged = ShelfEntry::from_path("/Users/tester/Desktop/Existing.pdf");
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![staged]));
    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::AirDrop),
    });
    session.platform_mut().clear_commands();

    let p1 = PathBuf::from("/Users/tester/Desktop/Deck.pdf");
    let p2 = PathBuf::from("/Users/tester/Desktop/Photo.png");
    let p1_dup = PathBuf::from("/Users/tester/Desktop/./Deck.pdf");
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![p1.clone(), p2.clone(), p1_dup],
    });

    assert_eq!(
        session.machine().shelf().items().len(),
        1,
        "an AirDrop drop must never append Shelf items"
    );
    assert_eq!(
        session.machine().shelf().items()[0].display_name(),
        "Existing.pdf"
    );
    assert!(
        !session.platform().commands().iter().any(|c| matches!(
            c,
            PlatformCommand::SaveShelf(_) | PlatformCommand::PrepareShelfItem { .. }
        )),
        "an AirDrop drop must not stage or persist anything in the Shelf"
    );
    assert!(!session.machine().drop().is_active());
    assert!(!session.machine().drop().is_airdrop_highlighted());
    assert!(
        !session.machine().drop().is_shelf_highlighted(),
        "an AirDrop drop must never highlight the Shelf destination"
    );

    let (session_id, target, items) = share_command(&session);
    assert_eq!(target, ShareTarget::AirDrop);
    assert_eq!(
        items,
        vec![
            ShareFileSpec {
                path: p1,
                bookmark_b64: None,
            },
            ShareFileSpec {
                path: p2,
                bookmark_b64: None,
            },
        ],
        "dropped file URLs are shared once, in drag order"
    );
    let anchor = session
        .platform()
        .commands()
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems { anchor, .. } => Some(*anchor),
            _ => None,
        })
        .flatten()
        .expect("the native share must carry an overlay anchor");
    assert!(
        DropLayout::default().airdrop.contains(anchor.x, anchor.y),
        "share anchor {anchor:?} must sit inside the AirDrop zone"
    );

    assert!(session.machine().share().is_active());
    assert_eq!(
        session.machine().share().active_session_id(),
        Some(session_id)
    );
    assert!(session.machine().is_close_fenced());
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
}

#[test]
fn airdrop_drop_while_warm_expands_first_then_starts_the_share() {
    let mut session = session();
    session.platform_mut().clear_commands();
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![PathBuf::from("/Users/tester/Desktop/Urgent.pdf")],
    });

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    assert_eq!(session.platform().overlay_size(), Some((680.0, 220.0)));
    assert!(session.platform().overlay_visible());
    assert!(session.machine().shelf().is_empty());

    let commands = session.platform().commands();
    let resize = commands
        .iter()
        .position(|c| matches!(c, PlatformCommand::ResizeOverlay { .. }))
        .expect("expanding first must resize the overlay");
    let show = commands
        .iter()
        .position(|c| *c == PlatformCommand::ShowOverlay)
        .expect("expanding first must show the overlay");
    let share = commands
        .iter()
        .position(|c| matches!(c, PlatformCommand::ShareItems { .. }))
        .expect("the queued AirDrop drop must share once expanded");
    assert!(
        resize < show && show < share,
        "the queued drop must share only after the expanded overlay exists: {commands:?}"
    );
    assert!(session.machine().share().is_active());
}

#[test]
fn airdrop_drop_while_deep_dormant_expands_first_then_starts_the_share() {
    let mut session = session();
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("deep dormant timer armed");
    session.dispatch(deep);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![PathBuf::from("/Users/tester/Desktop/Deep.pdf")],
    });

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    let commands = session.platform().commands();
    let show = commands
        .iter()
        .position(|c| *c == PlatformCommand::ShowOverlay)
        .expect("a deep-dormant drop must reveal the expanded overlay");
    let share = commands
        .iter()
        .position(|c| matches!(c, PlatformCommand::ShareItems { .. }))
        .expect("a deep-dormant drop must share after expanding");
    assert!(show < share, "{commands:?}");
    assert!(session.machine().share().is_active());
    assert!(session.machine().shelf().is_empty());
}

#[test]
fn airdrop_drop_completion_without_pointer_hover_resumes_collapse() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    // No `PointerEnteredNotch`: a Finder drag/drop may hand us the file without Rune ever
    // reporting a pointer hover, so the drop must not synthesize one that never clears.
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![PathBuf::from("/Users/tester/Desktop/NoHover.pdf")],
    });
    let (session_id, _, _) = share_command(&session);
    assert!(!session.machine().is_hovered());

    session.dispatch(PlatformEvent::ShareCompleted { session_id });
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());
    let leave = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("completion without a pointer hover must resume auto-collapse");
    session.dispatch(leave);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn airdrop_drop_completion_shows_feedback_and_releases_the_close_fence() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::PointerEnteredNotch);

    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![PathBuf::from("/Users/tester/Desktop/Done.pdf")],
    });
    let (session_id, _, _) = share_command(&session);

    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none(),
        "the active AirDrop session must fence auto-collapse"
    );

    session.dispatch(PlatformEvent::ShareCompleted { session_id });
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());
    assert_eq!(
        session.machine().share().last_outcome(),
        Some(&ShareOutcome::Completed {
            target: ShareTarget::AirDrop,
            item_count: 1,
        })
    );

    let leave = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("completion resumes normal hover-leave collapse");
    session.dispatch(leave);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.machine().share().last_outcome().is_none());
}

#[test]
fn airdrop_drop_cancellation_clears_the_session_quietly() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![PathBuf::from("/Users/tester/Desktop/Cancelled.pdf")],
    });
    let (session_id, _, _) = share_command(&session);

    session.dispatch(PlatformEvent::ShareCancelled { session_id });
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());
    assert_eq!(session.machine().share().last_outcome(), None);
    let leave = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("cancellation without a pointer hover must resume auto-collapse");
    session.dispatch(leave);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn airdrop_drop_failure_clears_the_fence_and_keeps_the_reason_visible() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![PathBuf::from("/Users/tester/Desktop/Failed.pdf")],
    });
    let (session_id, _, _) = share_command(&session);

    session.dispatch(PlatformEvent::ShareFailed {
        session_id,
        reason: "AirDrop unavailable".into(),
    });
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());
    assert_eq!(
        session.machine().share().last_outcome(),
        Some(&ShareOutcome::Failed {
            target: ShareTarget::AirDrop,
            reason: "AirDrop unavailable".into(),
        })
    );
}

#[test]
fn escape_during_an_airdrop_drop_cancels_the_session_before_collapsing() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![PathBuf::from("/Users/tester/Desktop/Escape.pdf")],
    });
    let (session_id, _, _) = share_command(&session);
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::EscapePressed);

    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());
    let commands = session.platform().commands();
    let cancel = commands
        .iter()
        .position(|c| *c == PlatformCommand::CancelShare { session_id })
        .expect("Escape must cancel the native share session");
    let hide = commands
        .iter()
        .position(|c| *c == PlatformCommand::EnterWarmDormant)
        .expect("Escape must collapse the notch");
    assert!(cancel < hide, "{commands:?}");
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn empty_airdrop_drop_starts_no_share_and_stages_nothing() {
    let mut session = session();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: Vec::new(),
    });

    assert!(session.machine().shelf().is_empty());
    assert!(!session.machine().share().is_active());
    assert!(
        !session
            .platform()
            .commands()
            .iter()
            .any(|c| matches!(c, PlatformCommand::ShareItems { .. }))
    );
}
