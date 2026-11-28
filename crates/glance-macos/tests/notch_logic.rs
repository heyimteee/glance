//! Seam-4 logic tests for the platform-independent notch integration decisions:
//! passive-edge crossing, drag filtering, AirDrop anchor/error classification and
//! managed-space parsing fallbacks. AppKit FFI bodies are exercised by the live harnesses.

#![cfg(target_os = "macos")]

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::platform::PlatformEvent;
use glance_macos::airdrop::{anchor_rect_in_view, is_user_cancelled_error};
use glance_macos::fullscreen::{
    RawDisplaySpaces, RawSpaceEntry, parse_managed_display_spaces,
};
use glance_macos::hover::{EdgeWakeEvent, PassiveEdgeTracker};

fn display(uuid: &str, id: u32, primary: bool, frame: Rect) -> DisplayGeometry {
    DisplayGeometry {
        uuid: uuid.into(),
        display_id: id,
        name: None,
        frame,
        visible_frame: frame,
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: primary,
    }
}

fn macbook() -> DisplayGeometry {
    display(
        "MACBOOK",
        42,
        true,
        Rect::new(0.0, 0.0, 1_512.0, 982.0),
    )
}

#[test]
fn edge_events_map_to_the_exact_platform_events() {
    assert_eq!(
        EdgeWakeEvent::PointerEntered.into_platform_event(),
        PlatformEvent::PointerEnteredNotch
    );
    assert_eq!(
        EdgeWakeEvent::PointerLeft.into_platform_event(),
        PlatformEvent::PointerLeftNotch
    );
    assert_eq!(
        EdgeWakeEvent::DragEntered.into_platform_event(),
        PlatformEvent::DragEnteredNotch
    );
    assert_eq!(
        EdgeWakeEvent::DragLeft.into_platform_event(),
        PlatformEvent::DragLeftNotch
    );
    assert_eq!(
        EdgeWakeEvent::Armed {
            pointer_inside: true
        }
        .into_platform_event(),
        PlatformEvent::PointerWakeArmed {
            pointer_inside: true
        }
    );
}

#[test]
fn tracker_initial_sync_and_focus_recheck_cover_parked_and_outside_pointers() {
    let displays = vec![macbook()];
    let mut tracker = PassiveEdgeTracker::new(&displays, None);
    assert_eq!(tracker.primary_height(), 982.0);
    assert!(tracker.wake_rect().is_some());
    assert!(tracker.leave_rect().is_some());
    assert!(tracker.focus_rect().is_none());

    assert!(tracker.sync_initial_pointer_top_down(756.0, 10.0));
    assert!(!tracker.sync_initial_pointer_top_down(100.0, 500.0));
    assert!(!tracker.sync_initial_pointer_appkit(100.0, 500.0));
    assert!(tracker.sync_initial_pointer_appkit(756.0, 972.0));

    let pill = Rect::new(526.0, 0.0, 460.0, 52.0);
    tracker.set_focus_rect(Some(pill));
    assert_eq!(tracker.focus_rect(), Some(pill));
    assert_eq!(
        tracker.recheck_focus_appkit(700.0, 972.0),
        Some(EdgeWakeEvent::PointerEntered),
        "a pointer parked on a wing enters when the focus shape is armed"
    );
    tracker.set_focus_rect(None);
    assert!(tracker.focus_rect().is_none());

    // A display snapshot without a primary falls back to the first display.
    let external = display(
        "EXTERNAL",
        7,
        false,
        Rect::new(0.0, 0.0, 1_000.0, 800.0),
    );
    let mut fallback = PassiveEdgeTracker::new(&[external], None);
    assert_eq!(fallback.primary_height(), 800.0);
    assert!(fallback.wake_rect().is_some());

    // Retargeting clears a compact-pill focus so the machine can re-arm it on new geometry.
    tracker.set_focus_rect(Some(pill));
    tracker.set_displays(&displays, Some(99));
    assert!(tracker.focus_rect().is_none());
    assert!(tracker.wake_rect().is_none());
}

#[test]
fn appkit_drag_variants_and_mouse_up_emit_balanced_enter_leave() {
    let displays = vec![macbook()];
    let mut tracker = PassiveEdgeTracker::new(&displays, None);
    tracker.on_left_mouse_down(10);
    assert_eq!(
        tracker.on_left_mouse_dragged_appkit(700.0, 972.0, 10, || true),
        None,
        "no drag-content change yet"
    );
    assert_eq!(
        tracker.on_left_mouse_dragged_appkit(700.0, 972.0, 11, || false),
        None,
        "unsupported payloads never wake"
    );
    assert_eq!(
        tracker.on_left_mouse_dragged_appkit(700.0, 972.0, 12, || true),
        Some(EdgeWakeEvent::DragEntered)
    );
    assert_eq!(
        tracker.on_left_mouse_dragged_appkit(100.0, 500.0, 12, || true),
        Some(EdgeWakeEvent::DragLeft)
    );
    assert_eq!(tracker.on_left_mouse_up(), None);

    tracker.on_left_mouse_down(20);
    assert_eq!(
        tracker.on_left_mouse_dragged_top_down(756.0, 10.0, 21, || true),
        Some(EdgeWakeEvent::DragEntered)
    );
    assert_eq!(tracker.on_left_mouse_up(), Some(EdgeWakeEvent::DragLeft));
    assert_eq!(tracker.on_left_mouse_up(), None);

    // A drag that starts without a baseline is ignored.
    let mut idle = PassiveEdgeTracker::new(&displays, None);
    assert_eq!(idle.on_left_mouse_dragged_top_down(756.0, 10.0, 1, || true), None);
}

#[test]
fn airdrop_anchor_and_user_cancellation_classification() {
    assert_eq!(
        anchor_rect_in_view(Some((100.0, 20.0)), (400.0, 300.0), true),
        (100.0, 20.0, 1.0, 1.0, true)
    );
    assert_eq!(
        anchor_rect_in_view(Some((100.0, 20.0)), (400.0, 300.0), false),
        (100.0, 280.0, 1.0, 1.0, false)
    );
    assert_eq!(
        anchor_rect_in_view(Some((-5.0, 9_999.0)), (400.0, 300.0), false),
        (1.0, 1.0, 1.0, 1.0, false)
    );
    assert_eq!(
        anchor_rect_in_view(None, (400.0, 300.0), true),
        (200.0, 284.0, 1.0, 1.0, true)
    );
    assert_eq!(
        anchor_rect_in_view(None, (400.0, 300.0), false),
        (200.0, 16.0, 1.0, 1.0, false)
    );
    assert_eq!(
        anchor_rect_in_view(None, (0.0, 0.0), true),
        (0.5, 1.0, 1.0, 1.0, true)
    );

    assert!(is_user_cancelled_error("NSCocoaErrorDomain", 3072));
    assert!(is_user_cancelled_error("NSOSStatusErrorDomain", -128));
    assert!(!is_user_cancelled_error("NSCocoaErrorDomain", 4));
    assert!(!is_user_cancelled_error("NSOSStatusErrorDomain", 0));
}

#[test]
fn managed_space_parsing_skips_unmappable_and_empty_display_identifiers() {
    let raw = vec![
        RawDisplaySpaces {
            display_identifier: "Main".into(),
            current_space_id: Some(1),
            spaces: vec![RawSpaceEntry::default()],
        },
        RawDisplaySpaces {
            display_identifier: String::new(),
            current_space_id: Some(2),
            spaces: vec![RawSpaceEntry::default()],
        },
        RawDisplaySpaces {
            display_identifier: "MACBOOK".into(),
            current_space_id: Some(3),
            spaces: vec![RawSpaceEntry {
                managed_space_id: 3,
                space_type: 4,
                has_tile_layout_manager: false,
                pids: vec![100, 100, 0, -1],
            }],
        },
    ];
    let states = parse_managed_display_spaces(&raw, None, |pid| {
        (pid == 100).then(|| "com.example.Fullscreen".to_string())
    });
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].display_uuid, "MACBOOK");
    assert!(states[0].is_fullscreen);
    assert_eq!(states[0].app_bundle_ids, vec!["com.example.Fullscreen"]);

    let with_primary = parse_managed_display_spaces(&raw, Some("PRIMARY"), |_| None);
    assert_eq!(with_primary.len(), 2);
    assert_eq!(with_primary[0].display_uuid, "PRIMARY");
    assert!(!with_primary[0].is_fullscreen);
}
