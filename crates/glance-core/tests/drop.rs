//! Core drop-routing contract: one shared geometry for rendering and hit-testing, one
//! pointer-driven drop state, and zone-explicit staging (ticket #14).

use glance_core::display::Rect;
use glance_core::drop::{DropLayout, DropState, DropTarget, DropZone};

const EPS: f32 = 0.01;

fn assert_rect_approx(actual: Rect, expected: Rect) {
    for (label, a, e) in [
        ("x", actual.x, expected.x),
        ("y", actual.y, expected.y),
        ("width", actual.width, expected.width),
        ("height", actual.height, expected.height),
    ] {
        assert!(
            (a - e).abs() <= EPS,
            "{label} mismatch: actual={actual:?}, expected={expected:?}"
        );
    }
}

#[test]
fn shared_drop_layout_matches_the_expanded_notch_and_shelf_columns() {
    let layout = DropLayout::default();

    assert_rect_approx(layout.canvas, Rect::new(0.0, 0.0, 680.0, 220.0));
    assert_rect_approx(layout.shell, Rect::new(20.0, 0.0, 640.0, 190.0));
    // Content is inset 18 pt from the 602 pt core, below the 24 pt header + 5 pt gaps.
    assert_rect_approx(layout.content, Rect::new(57.0, 49.0, 566.0, 125.0));
    // AirDrop is the full-height left column; the 400 pt tray sits right of a 12 pt gap.
    assert_rect_approx(layout.airdrop, Rect::new(57.0, 49.0, 154.0, 125.0));
    assert_rect_approx(layout.shelf, Rect::new(223.0, 49.0, 400.0, 125.0));
    assert_eq!(layout.airdrop.width, DropLayout::AIRDROP_WIDTH);
    assert_eq!(layout.shelf.width, DropLayout::SHELF_WIDTH);
    assert_eq!(layout.airdrop.y, layout.content.y);
    assert_eq!(layout.airdrop.height, layout.content.height);
    assert_eq!(layout.shelf.y, layout.content.y);
    assert_eq!(layout.shelf.height, layout.content.height);
    assert!(
        (layout.airdrop.x + layout.airdrop.width + DropLayout::ZONE_GAP - layout.shelf.x).abs()
            <= EPS
    );
    assert!(
        (layout.shelf.x + layout.shelf.width - (layout.content.x + layout.content.width)).abs()
            <= EPS
    );
}

#[test]
fn drop_layout_hit_testing_is_zone_explicit_and_neutral_inside_the_shell() {
    let layout = DropLayout::default();

    assert_eq!(
        layout.target_at(280.0, 115.0),
        DropTarget {
            active: true,
            zone: Some(DropZone::Shelf)
        }
    );
    assert_eq!(
        layout.target_at(134.0, 115.0),
        DropTarget {
            active: true,
            zone: Some(DropZone::AirDrop)
        }
    );

    // Entering the notch itself (header/shoulders) is drop-ready but selects no zone.
    assert_eq!(
        layout.target_at(340.0, 30.0),
        DropTarget {
            active: true,
            zone: None
        }
    );
    assert_eq!(
        layout.target_at(217.0, 115.0),
        DropTarget {
            active: true,
            zone: None
        },
        "the gap between columns is neutral, not Shelf"
    );
    assert_eq!(
        layout.target_at(340.0, 180.0),
        DropTarget {
            active: true,
            zone: None
        },
        "the shell area below the content row is neutral"
    );

    // Exact column boundaries: AirDrop owns x=57..211, the gap 211..223, the tray 223..623.
    assert_eq!(
        layout.target_at(210.99, 115.0).zone,
        Some(DropZone::AirDrop)
    );
    assert_eq!(layout.target_at(211.0, 115.0).zone, None);
    assert_eq!(layout.target_at(222.99, 115.0).zone, None);
    assert_eq!(layout.target_at(223.0, 115.0).zone, Some(DropZone::Shelf));
    assert_eq!(layout.target_at(622.99, 115.0).zone, Some(DropZone::Shelf));
    assert_eq!(layout.target_at(623.0, 115.0).zone, None);
    // Both columns start at the content top and end at the content bottom.
    assert_eq!(layout.target_at(134.0, 48.99).zone, None);
    assert_eq!(layout.target_at(134.0, 49.0).zone, Some(DropZone::AirDrop));
    assert_eq!(layout.target_at(280.0, 48.99).zone, None);
    assert_eq!(layout.target_at(280.0, 49.0).zone, Some(DropZone::Shelf));
    assert_eq!(layout.target_at(280.0, 173.99).zone, Some(DropZone::Shelf));
    assert_eq!(layout.target_at(280.0, 174.0).zone, None);

    // Outside the shell canvas margins nothing accepts a drop at all.
    assert_eq!(layout.target_at(5.0, 115.0), DropTarget::default());
    assert_eq!(layout.target_at(340.0, 190.0), DropTarget::default());
}

#[test]
fn one_drop_state_tracks_active_and_zone_with_revision_fenced_highlight_changes() {
    let mut drop = DropState::default();
    assert_eq!(drop.revision(), 0);
    assert!(!drop.is_active());
    assert_eq!(drop.zone(), None);

    // Redundant inactive updates must not invalidate UI memo entries.
    assert!(!drop.apply(DropTarget::default()));
    assert_eq!(drop.revision(), 0);

    // Entering the notch alone is drop-ready but highlights no zone.
    assert!(drop.apply(DropTarget {
        active: true,
        zone: None
    }));
    assert_eq!(drop.revision(), 1);
    assert!(drop.is_active());
    assert!(!drop.is_shelf_highlighted());
    assert!(!drop.is_airdrop_highlighted());
    assert!(!drop.apply(DropTarget {
        active: true,
        zone: None
    }));
    assert_eq!(drop.revision(), 1);

    // Entering a zone bumps the revision exactly once; staying in it does not.
    assert!(drop.apply(DropTarget {
        active: true,
        zone: Some(DropZone::Shelf)
    }));
    assert_eq!(drop.revision(), 2);
    assert!(drop.is_shelf_highlighted());
    assert!(!drop.is_airdrop_highlighted());
    assert!(!drop.apply(DropTarget {
        active: true,
        zone: Some(DropZone::Shelf)
    }));
    assert_eq!(drop.revision(), 2);

    // Moving to the other zone bumps once and only that zone highlights.
    assert!(drop.apply(DropTarget {
        active: true,
        zone: Some(DropZone::AirDrop)
    }));
    assert_eq!(drop.revision(), 3);
    assert!(!drop.is_shelf_highlighted());
    assert!(drop.is_airdrop_highlighted());

    assert!(drop.clear());
    assert_eq!(drop.revision(), 4);
    assert!(!drop.is_active());
    assert_eq!(drop.zone(), None);
    assert!(!drop.clear());
    assert_eq!(drop.revision(), 4);
}

mod machine {
    use std::path::PathBuf;
    use std::time::Duration;

    use glance_core::display::{DisplayGeometry, Rect};
    use glance_core::drop::{DropTarget, DropZone};
    use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
    use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};

    fn display() -> DisplayGeometry {
        DisplayGeometry {
            uuid: "DROP-MBP-UUID".into(),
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
            hover_delay: Duration::from_millis(200),
            leave_delay: Duration::from_millis(250),
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        }
    }

    #[test]
    fn entering_the_notch_with_a_drag_opens_shelf_but_never_highlights_it() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));

        session.dispatch(PlatformEvent::DragEnteredNotch);

        assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
        assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
        assert!(session.machine().drop().is_active());
        assert_eq!(session.machine().drop().zone(), None);
        assert!(!session.machine().drop().is_shelf_highlighted());

        // A drop session fences auto-collapse even when the pointer leaves.
        session.dispatch(PlatformEvent::PointerEnteredNotch);
        session.dispatch(PlatformEvent::PointerLeftNotch);
        assert!(
            session
                .platform()
                .pending_timer(TimerKind::HoverLeave)
                .is_none()
        );
        assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

        session.dispatch(PlatformEvent::DragLeftNotch);
        assert!(!session.machine().drop().is_active());
        let leave = session
            .platform_mut()
            .fire_timer(TimerKind::HoverLeave)
            .expect("leaving the drag resumes normal collapse");
        session.dispatch(leave);
        assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    }

    #[test]
    fn shelf_zone_highlight_and_drop_stage_through_the_existing_pipeline() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::ToggleNotch);
        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::Shelf),
        });

        assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
        assert!(session.machine().drop().is_shelf_highlighted());
        assert!(!session.machine().drop().is_airdrop_highlighted());

        session.platform_mut().clear_commands();
        let p1 = PathBuf::from("/Users/tester/Desktop/Proposal.pdf");
        let p2 = PathBuf::from("/Users/tester/Desktop/Design.png");
        let p1_dup = PathBuf::from("/Users/tester/Desktop/./Proposal.pdf");
        session.dispatch(PlatformEvent::DropFilesDropped {
            zone: DropZone::Shelf,
            paths: vec![p1.clone(), p2.clone(), p1_dup],
        });

        assert!(!session.machine().drop().is_active());
        assert_eq!(session.machine().shelf().items().len(), 2);
        assert_eq!(
            session.machine().shelf().items()[0].display_name(),
            "Proposal.pdf"
        );
        assert_eq!(session.platform().saved_shelf_snapshots().len(), 1);
        assert_eq!(
            session
                .platform()
                .commands()
                .iter()
                .filter(|c| matches!(c, PlatformCommand::PrepareShelfItem { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn a_stale_passive_drag_wake_never_downgrades_the_zone_highlight() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::Shelf),
        });
        assert!(session.machine().drop().is_shelf_highlighted());

        session.dispatch(PlatformEvent::DragEnteredNotch);
        assert!(session.machine().drop().is_shelf_highlighted());
        assert_eq!(session.machine().drop().zone(), Some(DropZone::Shelf));
    }

    #[test]
    fn moving_the_drag_to_the_other_zone_swaps_the_highlight_without_reopening() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::ToggleNotch);
        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::Shelf),
        });
        session.platform_mut().clear_commands();

        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::AirDrop),
        });
        assert!(session.machine().drop().is_airdrop_highlighted());
        assert!(!session.machine().drop().is_shelf_highlighted());
        assert!(
            session.platform().commands().is_empty(),
            "zone-only changes must not resize, show, or re-request thumbnails"
        );
    }

    #[test]
    fn airdrop_zone_drops_share_without_staging() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::ToggleNotch);
        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::AirDrop),
        });
        assert!(session.machine().drop().is_airdrop_highlighted());
        assert!(!session.machine().drop().is_shelf_highlighted());
        session.platform_mut().clear_commands();

        session.dispatch(PlatformEvent::DropFilesDropped {
            zone: DropZone::AirDrop,
            paths: vec![PathBuf::from("/Users/tester/Desktop/Deck.pdf")],
        });

        assert!(session.machine().shelf().is_empty());
        assert!(!session.machine().drop().is_active());
        assert!(
            session.platform().commands().iter().any(|c| matches!(
                c,
                PlatformCommand::ShareItems {
                    target: glance_core::share::ShareTarget::AirDrop,
                    ..
                }
            )),
            "ticket #15 routes AirDrop-zone drops to the native share"
        );
        assert!(
            !session.platform().commands().iter().any(|c| matches!(
                c,
                PlatformCommand::SaveShelf(_) | PlatformCommand::PrepareShelfItem { .. }
            )),
            "AirDrop-zone drops must never stage Shelf items"
        );
    }

    #[test]
    fn a_drop_arriving_while_compact_expands_first_then_stages() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
        assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
        session.platform_mut().clear_commands();

        session.dispatch(PlatformEvent::DropFilesDropped {
            zone: DropZone::Shelf,
            paths: vec![PathBuf::from("/Users/tester/Desktop/Urgent.pdf")],
        });

        assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
        assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
        assert_eq!(session.machine().shelf().items().len(), 1);
        assert!(
            session
                .platform()
                .commands()
                .contains(&PlatformCommand::ShowOverlay)
        );
    }

    #[test]
    fn drop_hover_cancels_and_rearms_the_leave_timer_cleanly() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::ToggleNotch);
        session.dispatch(PlatformEvent::PointerEnteredNotch);
        session.dispatch(PlatformEvent::PointerLeftNotch);
        assert!(
            session
                .platform()
                .pending_timer(TimerKind::HoverLeave)
                .is_some()
        );

        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::Shelf),
        });
        assert!(
            session
                .platform()
                .pending_timer(TimerKind::HoverLeave)
                .is_none(),
            "drop hover must cancel a pending collapse"
        );

        session.dispatch(PlatformEvent::DropSessionChanged {
            active: false,
            zone: None,
        });
        let leave = session
            .platform_mut()
            .fire_timer(TimerKind::HoverLeave)
            .expect("leaving the drop resumes collapse");
        session.dispatch(leave);
        assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    }

    #[test]
    fn scene_drop_state_is_exposed_for_headless_highlight_snapshots() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::ToggleNotch);
        session.machine_mut().set_drop_for_scene(DropTarget {
            active: true,
            zone: None,
        });
        assert!(session.machine().drop().is_active());
        assert_eq!(session.machine().drop().zone(), None);
        session.machine_mut().set_drop_for_scene(DropTarget {
            active: true,
            zone: Some(DropZone::AirDrop),
        });
        assert!(session.machine().drop().is_airdrop_highlighted());
        session
            .machine_mut()
            .set_drop_for_scene(DropTarget::default());
        assert!(!session.machine().drop().is_active());
    }
}
