use std::path::PathBuf;
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::drop::DropZone;
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind, TrayAction};
use glance_core::share::{ShareAnchor, ShareFileSpec, ShareOutcome, ShareTarget};
use glance_core::shelf::ShelfEntry;

fn mbp_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MBP-AIRDROP-UUID".into(),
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
fn startup_and_idle_emit_zero_sharing_commands() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    assert!(
        !session.platform().commands().iter().any(|c| matches!(
            c,
            PlatformCommand::ShareItems { .. } | PlatformCommand::CancelShare { .. }
        )),
        "startup must emit zero sharing commands (strictly lazy)"
    );
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());

    // Expanding onto Shelf and returning to DeepDormant must still emit zero sharing commands.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::EscapePressed);
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("deep dormant timer armed");
    session.dispatch(deep);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(
        !session.platform().commands().iter().any(|c| matches!(
            c,
            PlatformCommand::ShareItems { .. } | PlatformCommand::CancelShare { .. }
        )),
        "idle lifecycle and opening Shelf without sharing must emit zero sharing commands"
    );
}

#[test]
fn airdrop_zone_highlight_is_zone_explicit_and_staged_share_fences_collapse_until_done() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::DropSessionChanged {
        active: true,
        zone: Some(DropZone::AirDrop),
    });
    assert!(session.machine().drop().is_airdrop_highlighted());
    assert!(!session.machine().drop().is_shelf_highlighted());

    // Ticket #15: an AirDrop-zone drop starts the native share without staging.
    session.platform_mut().clear_commands();
    let p1 = PathBuf::from("/Users/tester/Desktop/Deck.pdf");
    let p2 = PathBuf::from("/Users/tester/Desktop/Photo.png");
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: vec![p1.clone(), p2.clone()],
    });
    assert!(
        session.machine().shelf().is_empty(),
        "dropping onto AirDrop zone must not stage onto the Shelf"
    );
    assert!(!session.machine().drop().is_active());
    let dropped_session_id = session
        .platform()
        .commands()
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target,
                items,
                anchor,
            } => {
                assert_eq!(*target, ShareTarget::AirDrop);
                assert!(anchor.is_some(), "drop share must anchor to the overlay");
                assert_eq!(
                    items,
                    &vec![
                        ShareFileSpec {
                            path: p1.clone(),
                            bookmark_b64: None,
                        },
                        ShareFileSpec {
                            path: p2.clone(),
                            bookmark_b64: None,
                        },
                    ]
                );
                Some(*session_id)
            }
            _ => None,
        })
        .expect("AirDrop-zone drops must emit ShareItems { target: AirDrop }");
    assert!(session.machine().share().is_active());
    assert!(session.machine().is_close_fenced());
    assert!(
        !session.platform().commands().iter().any(|c| matches!(
            c,
            PlatformCommand::SaveShelf(_) | PlatformCommand::PrepareShelfItem { .. }
        )),
        "AirDrop-zone drops must never persist Shelf items"
    );
    session.dispatch(PlatformEvent::ShareCompleted {
        session_id: dropped_session_id,
    });
    assert!(!session.machine().is_close_fenced());

    // Quick AirDrop of already-staged items still fences auto-collapse until completion.
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![
        ShelfEntry::from_path(&p1),
        ShelfEntry::from_path(&p2),
    ]));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShareStagedShelfItems {
        target: ShareTarget::AirDrop,
        anchor: None,
    });

    let session_id = session
        .platform()
        .commands()
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target,
                items,
                anchor,
            } => {
                assert_eq!(*target, ShareTarget::AirDrop);
                assert_eq!(*anchor, None);
                assert_eq!(
                    items,
                    &vec![
                        ShareFileSpec {
                            path: p1.clone(),
                            bookmark_b64: None,
                        },
                        ShareFileSpec {
                            path: p2.clone(),
                            bookmark_b64: None,
                        },
                    ]
                );
                Some(*session_id)
            }
            _ => None,
        })
        .expect("staged quick AirDrop must emit ShareItems { target: AirDrop }");
    assert!(
        session.machine().is_close_fenced(),
        "active AirDrop session must activate auto-close fence"
    );

    // Moving pointer outside the notch while AirDrop sheet is open must NOT collapse Glance!
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none(),
        "pointer leave during active AirDrop must NOT schedule HoverLeave"
    );
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Completing AirDrop clears the share fence and resumes normal hover-leave collapse!
    session.dispatch(PlatformEvent::ShareCompleted { session_id });
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());

    let leave_fire = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("HoverLeave must arm once AirDrop completes while pointer is outside");
    session.dispatch(leave_fire);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(
        session.machine().share().last_outcome(),
        None,
        "collapsing after share completion clears transient share feedback"
    );
}

#[test]
fn share_cancelled_and_share_failed_clear_fence_cleanly_and_resume_collapse() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::PointerEnteredNotch);

    // 1. Cancelled share resets quietly and resumes collapse on pointer leave.
    session.platform_mut().clear_commands();
    let notes = ShelfEntry::from_path("/Users/tester/Desktop/Notes.txt");
    let notes_id = notes.id().to_string();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![notes]));
    session.dispatch(PlatformEvent::ShareShelfItem {
        id: notes_id,
        target: ShareTarget::AirDrop,
        anchor: None,
    });
    let s1 = session
        .machine()
        .share()
        .active_session_id()
        .expect("session 1 active");
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(session.machine().is_close_fenced());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none()
    );

    session.dispatch(PlatformEvent::ShareCancelled { session_id: s1 });
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());
    assert_eq!(session.machine().share().last_outcome(), None);
    let leave1 = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("HoverLeave must arm after ShareCancelled");
    session.dispatch(leave1);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // 2. Failed share records error feedback, clears fence, and resumes collapse cleanly.
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    let missing = ShelfEntry::from_path("/Users/tester/Desktop/Missing.pdf");
    let missing_id = missing.id().to_string();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![missing]));
    session.dispatch(PlatformEvent::ShareShelfItem {
        id: missing_id,
        target: ShareTarget::AirDrop,
        anchor: None,
    });
    let s2 = session
        .machine()
        .share()
        .active_session_id()
        .expect("session 2 active");
    session.dispatch(PlatformEvent::PointerLeftNotch);

    session.dispatch(PlatformEvent::ShareFailed {
        session_id: s2,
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
    let leave2 = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("HoverLeave must arm after ShareFailed");
    session.dispatch(leave2);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn context_menu_airdrop_and_system_share_dispatch_bookmarks_and_survive_popup_fence_release() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    let mut staged = ShelfEntry::from_path("/Users/tester/Documents/Budget.pdf");
    staged.as_file_mut().expect("file").bookmark_b64 = Some("Ym9va21hcmstYnVkZ2V0".into());
    let staged_id = staged.id().to_string();

    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![staged]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::PointerEnteredNotch);

    // Right-click opens PopupMenu (external close fence) -> pointer moves to menu -> user picks AirDrop.
    session.dispatch(PlatformEvent::SetCloseFence { fenced: true });
    session.dispatch(PlatformEvent::PointerLeftNotch);
    session.platform_mut().clear_commands();

    let anchor = ShareAnchor { x: 260.0, y: 112.0 };
    session.dispatch(PlatformEvent::ShareShelfItem {
        id: staged_id.clone(),
        target: ShareTarget::AirDrop,
        anchor: Some(anchor),
    });
    // PopupMenu closes and releases its own SetCloseFence; active Share session MUST keep fence held!
    session.dispatch(PlatformEvent::SetCloseFence { fenced: false });

    assert!(
        session.machine().is_close_fenced(),
        "releasing popup fence must not drop close fence while AirDrop session is active"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none(),
        "must not arm HoverLeave when transitioning seamlessly from PopupMenu into AirDrop"
    );
    let s1 = session
        .platform()
        .commands()
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target,
                items,
                anchor: a,
            } => {
                assert_eq!(*target, ShareTarget::AirDrop);
                assert_eq!(*a, Some(anchor));
                assert_eq!(
                    items,
                    &vec![ShareFileSpec {
                        path: PathBuf::from("/Users/tester/Documents/Budget.pdf"),
                        bookmark_b64: Some("Ym9va21hcmstYnVkZ2V0".into()),
                    }]
                );
                Some(*session_id)
            }
            _ => None,
        })
        .expect("ShareShelfItem must emit ShareItems with bookmark");

    session.dispatch(PlatformEvent::ShareCompleted { session_id: s1 });
    assert!(!session.machine().is_close_fenced());

    // Now test SystemShare from context menu on the same staged item.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::SetCloseFence { fenced: true });
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShareShelfItem {
        id: staged_id,
        target: ShareTarget::SystemShare,
        anchor: Some(anchor),
    });
    session.dispatch(PlatformEvent::SetCloseFence { fenced: false });
    let s2 = session
        .platform()
        .commands()
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target,
                items,
                anchor: a,
            } => {
                assert_eq!(*target, ShareTarget::SystemShare);
                assert_eq!(*a, Some(anchor));
                assert_eq!(items.len(), 1);
                assert_eq!(
                    items[0].bookmark_b64.as_deref(),
                    Some("Ym9va21hcmstYnVkZ2V0")
                );
                Some(*session_id)
            }
            _ => None,
        })
        .expect("SystemShare must emit ShareItems { target: SystemShare }");
    assert_ne!(s1, s2);
    session.dispatch(PlatformEvent::ShareCancelled { session_id: s2 });
    assert!(!session.machine().is_close_fenced());
}

#[test]
fn quick_share_of_staged_items_empty_guards_reentrant_fencing_and_teardown_cleanup() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();

    // Empty shelf or empty drop must never activate share session or fence auto-collapse.
    session.dispatch(PlatformEvent::ShareStagedShelfItems {
        target: ShareTarget::AirDrop,
        anchor: None,
    });
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths: Vec::new(),
    });
    session.dispatch(PlatformEvent::ShareShelfItem {
        id: "nonexistent".into(),
        target: ShareTarget::SystemShare,
        anchor: None,
    });
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());
    assert!(
        !session
            .platform()
            .commands()
            .iter()
            .any(|c| matches!(c, PlatformCommand::ShareItems { .. }))
    );

    // Stage 2 items with bookmarks and trigger quick AirDrop of all staged items.
    let mut a = ShelfEntry::from_path("/Users/tester/A.png");
    a.as_file_mut().expect("file").bookmark_b64 = Some("Ym0tYQ==".into());
    let mut b = ShelfEntry::from_path("/Users/tester/B.pdf");
    b.as_file_mut().expect("file").bookmark_b64 = Some("Ym0tYg==".into());
    session.dispatch(PlatformEvent::ShelfItemsLoaded(vec![a, b]));
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ShareStagedShelfItems {
        target: ShareTarget::AirDrop,
        anchor: None,
    });
    let s1 = session
        .machine()
        .share()
        .active_session_id()
        .expect("session 1 active");
    assert!(session.platform().commands().iter().any(|c| matches!(
        c,
        PlatformCommand::ShareItems {
            session_id,
            target: ShareTarget::AirDrop,
            items,
            ..
        } if *session_id == s1 && items.len() == 2
    )));

    // Re-entrant share request before s1 finishes must cancel s1 and start s2 cleanly.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShareStagedShelfItems {
        target: ShareTarget::SystemShare,
        anchor: Some(ShareAnchor { x: 400.0, y: 70.0 }),
    });
    let s2 = session
        .machine()
        .share()
        .active_session_id()
        .expect("session 2 active");
    assert_ne!(s1, s2);
    assert_eq!(
        session.platform().commands()[0],
        PlatformCommand::CancelShare { session_id: s1 },
        "re-entrant share must cancel superseded native session before starting the new one"
    );
    assert!(matches!(
        session.platform().commands()[1],
        PlatformCommand::ShareItems {
            session_id,
            target: ShareTarget::SystemShare,
            ..
        } if session_id == s2
    ));

    // Stale completion for s1 must be ignored and MUST NOT clear s2's close fence!
    session.dispatch(PlatformEvent::ShareCompleted { session_id: s1 });
    assert_eq!(session.machine().share().active_session_id(), Some(s2));
    assert!(session.machine().is_close_fenced());

    // ForceDeepDormant cancels active share unconditionally.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert!(!session.machine().share().is_active());
    assert!(!session.machine().is_close_fenced());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::CancelShare { session_id: s2 })
    );

    // TrayAction::Quit also cancels any active share before QuitApp.
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::ShareStagedShelfItems {
        target: ShareTarget::AirDrop,
        anchor: None,
    });
    let s3 = session
        .machine()
        .share()
        .active_session_id()
        .expect("session 3 active");
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TrayAction(TrayAction::Quit));
    let cancel_pos = session
        .platform()
        .commands()
        .iter()
        .position(|c| *c == PlatformCommand::CancelShare { session_id: s3 })
        .expect("Quit must emit CancelShare for active session");
    let quit_pos = session
        .platform()
        .commands()
        .iter()
        .position(|c| *c == PlatformCommand::QuitApp)
        .expect("Quit must emit QuitApp");
    assert!(
        cancel_pos < quit_pos,
        "CancelShare must run before QuitApp so native sharing handles release cleanly"
    );
}
