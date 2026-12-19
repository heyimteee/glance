// REG-030: see docs/regressions.md
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::platform::PlatformEvent;
use glance_macos::hover::{EdgeWakeEvent, PassiveEdgeTracker};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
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

fn external_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "EXTERNAL-UUID".into(),
        display_id: 2,
        name: Some("Studio Display".into()),
        frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    }
}

#[test]
fn emits_events_strictly_on_top_edge_boundary_crossings_with_zero_noise_outside_or_inside() {
    let displays = vec![macbook_display()];
    let mut tracker = PassiveEdgeTracker::new(&displays, Some(1));
    assert_eq!(
        tracker.wake_rect(),
        Some(Rect::new(625.0, 0.0, 262.0, 46.0))
    );

    // Moving anywhere outside the top-center notch wake band produces zero wake events.
    for (x, y) in [
        (100.0, 500.0),
        (756.0, 100.0),
        (400.0, 10.0),
        (1200.0, 10.0),
        (624.5, 10.0),
        (887.0, 10.0),
        (756.0, 46.5),
    ] {
        assert_eq!(tracker.on_mouse_moved_top_down(x, y), None);
    }

    // The band tolerates a pointer slightly outside the closed silhouette (left shoulder).
    assert_eq!(
        tracker.on_mouse_moved_top_down(630.0, 10.0),
        Some(EdgeWakeEvent::PointerEntered)
    );
    // Hysteresis: the exit band is slightly larger than the entry band, so a small outward
    // jitter across the entry boundary stays inside and emits no leave.
    assert_eq!(
        tracker.on_mouse_moved_top_down(620.0, 20.0),
        None,
        "a pointer already inside survives outward jitter at the entry boundary"
    );
    assert_eq!(
        tracker.on_mouse_moved_top_down(618.0, 20.0),
        Some(EdgeWakeEvent::PointerLeft)
    );
    tracker.sync_initial_pointer_top_down(756.0, 100.0);

    // Crossing into the notch fires PointerEntered exactly once.
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 10.0),
        Some(EdgeWakeEvent::PointerEntered)
    );
    assert_eq!(
        EdgeWakeEvent::PointerEntered.into_platform_event(),
        PlatformEvent::PointerEnteredNotch
    );

    // Moving around while remaining inside emits zero redundant events.
    for (x, y) in [(757.0, 11.0), (700.0, 0.0), (860.0, 37.0)] {
        assert_eq!(tracker.on_mouse_moved_top_down(x, y), None);
    }

    // Crossing out fires PointerLeft exactly once.
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 50.0),
        Some(EdgeWakeEvent::PointerLeft)
    );
    assert_eq!(tracker.on_mouse_moved_top_down(756.0, 60.0), None);
}

#[test]
fn appkit_top_edge_cursor_clamping_triggers_entry_and_initial_inside_sync_prevents_false_reopen() {
    let displays = vec![macbook_display()];
    let mut tracker = PassiveEdgeTracker::new(&displays, Some(1));

    // AppKit y == 982.0 (top screen edge) maps to top-down y == 0.0.
    assert_eq!(
        tracker.on_mouse_moved_appkit(756.0, 982.0),
        Some(EdgeWakeEvent::PointerEntered)
    );
    assert_eq!(
        tracker.on_mouse_moved_appkit(756.0, 900.0),
        Some(EdgeWakeEvent::PointerLeft)
    );

    // Sub-pixel AppKit top-edge overshoot (y == 982.5 -> top-down -0.5) still counts as inside.
    assert_eq!(
        tracker.on_mouse_moved_appkit(756.0, 982.5),
        Some(EdgeWakeEvent::PointerEntered)
    );

    // After Escape dismissal while pointer is still parked inside the notch, re-arming with
    // `sync_initial_pointer_appkit` suppresses false re-open until cursor exits and re-enters.
    tracker.sync_initial_pointer_appkit(756.0, 970.0);
    assert_eq!(tracker.on_mouse_moved_appkit(758.0, 971.0), None);
    assert_eq!(
        tracker.on_mouse_moved_appkit(758.0, 800.0),
        Some(EdgeWakeEvent::PointerLeft)
    );
    assert_eq!(
        tracker.on_mouse_moved_appkit(756.0, 970.0),
        Some(EdgeWakeEvent::PointerEntered)
    );
}

// REG-T139-1: see docs/regressions.md
#[test]
fn a_screen_parameter_change_on_the_same_target_keeps_the_compact_pill_focus_rect() {
    use glance_core::display::NotchGeometry;

    let displays = vec![macbook_display()];
    let mut tracker = PassiveEdgeTracker::new(&displays, Some(1));
    let notch = NotchGeometry::from_display(&displays[0]);
    let pill = displays[0].compact_pill_rect(notch);
    tracker.set_focus_rect(Some(pill));

    // An unrelated monitor connects: the target display and its wake band are unchanged. The
    // tracker must keep the pill shape, because the machine only re-pushes the focus when the
    // target changed; dropping it here left the wings dead until the pill changed phase.
    tracker.set_displays(&[macbook_display(), external_display()], Some(1));
    assert_eq!(
        tracker.focus_rect(),
        Some(pill),
        "an unrelated screen-parameter change must not clear the pill focus"
    );
    assert_eq!(
        tracker.on_mouse_moved_top_down(540.0, 26.0),
        Some(EdgeWakeEvent::PointerEntered),
        "a wing hover must still wake after the screen notification"
    );
    tracker.sync_initial_pointer_top_down(756.0, 200.0);

    // A real retarget still invalidates the pill shape for the old display.
    tracker.set_displays(&[macbook_display(), external_display()], Some(2));
    assert_eq!(
        tracker.focus_rect(),
        None,
        "a retargeted display must drop the old pill shape"
    );
}

#[test]
fn drag_filter_ignores_plain_window_or_text_drags_and_wakes_only_on_valid_content_drag() {
    let displays = vec![macbook_display()];
    let mut tracker = PassiveEdgeTracker::new(&displays, Some(1));

    // 1. Plain mouse drag (changeCount unchanged) never inspects pasteboard types or wakes.
    tracker.on_left_mouse_down(10);
    let mut queried = 0usize;
    let ev = tracker.on_left_mouse_dragged_top_down(756.0, 12.0, 10, || {
        queried += 1;
        true
    });
    assert_eq!(ev, None);
    assert_eq!(
        queried, 0,
        "pasteboard types must not be queried when changeCount is unchanged"
    );
    assert_eq!(tracker.on_left_mouse_up(), None);

    // 2. Drag with changed count but unsupported pasteboard types must not wake.
    tracker.on_left_mouse_down(10);
    let ev = tracker.on_left_mouse_dragged_top_down(756.0, 12.0, 11, || false);
    assert_eq!(ev, None);
    assert_eq!(tracker.on_left_mouse_up(), None);

    // 3. Real Finder file drag (changeCount increments + valid FileURL/URL/String type):
    //    queries pasteboard types ONCE and emits DragEntered on boundary crossing.
    tracker.on_left_mouse_down(11);
    let mut type_checks = 0usize;
    // Still outside notch -> recognized as content drag, but no wake yet.
    let outside = tracker.on_left_mouse_dragged_top_down(400.0, 400.0, 12, || {
        type_checks += 1;
        true
    });
    assert_eq!(outside, None);
    assert_eq!(type_checks, 1);

    // Crossing into top-center notch emits DragEntered without re-querying pasteboard.
    let entered = tracker.on_left_mouse_dragged_top_down(756.0, 12.0, 12, || {
        type_checks += 1;
        true
    });
    assert_eq!(entered, Some(EdgeWakeEvent::DragEntered));
    assert_eq!(type_checks, 1);

    // Staying inside emits nothing; dropping (`LeftMouseUp`) emits DragLeft once.
    assert_eq!(
        tracker.on_left_mouse_dragged_top_down(760.0, 14.0, 12, || {
            type_checks += 1;
            true
        }),
        None
    );
    assert_eq!(tracker.on_left_mouse_up(), Some(EdgeWakeEvent::DragLeft));
    assert_eq!(tracker.on_left_mouse_up(), None);
}

#[test]
fn retargeting_active_display_switches_passive_wake_zone_to_secondary_monitor() {
    let displays = vec![macbook_display(), external_display()];
    let mut tracker = PassiveEdgeTracker::new(&displays, Some(2));

    // Secondary monitor wake band: [2669.5, 0.0, 245.0, 33.0].
    assert_eq!(
        tracker.wake_rect(),
        Some(Rect::new(2669.5, 0.0, 245.0, 33.0))
    );
    assert_eq!(tracker.on_mouse_moved_top_down(756.0, 10.0), None);
    assert_eq!(
        tracker.on_mouse_moved_top_down(2792.0, 10.0),
        Some(EdgeWakeEvent::PointerEntered)
    );
}

#[test]
fn disconnecting_or_retargeting_display_clears_stale_wake_rect_and_resets_inside_state() {
    let displays = vec![macbook_display(), external_display()];
    let mut tracker = PassiveEdgeTracker::new(&displays, Some(2));

    // Enter wake zone on external Studio Display (id=2).
    assert_eq!(
        tracker.on_mouse_moved_top_down(2792.0, 10.0),
        Some(EdgeWakeEvent::PointerEntered)
    );

    // Studio Display disconnects before machine re-targets -> wake_rect becomes None (never
    // falsely triggers on MacBook primary display while explicitly targeting id=2).
    tracker.set_displays(&[macbook_display()], Some(2));
    assert_eq!(tracker.wake_rect(), None);
    assert_eq!(tracker.on_mouse_moved_top_down(756.0, 10.0), None);

    // Machine switches target to MacBook (id=1) -> stale inside flag was cleared, so moving
    // into MacBook's notch emits PointerEntered cleanly on the new display.
    tracker.set_displays(&[macbook_display()], Some(1));
    assert_eq!(
        tracker.wake_rect(),
        Some(Rect::new(625.0, 0.0, 262.0, 46.0))
    );
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 10.0),
        Some(EdgeWakeEvent::PointerEntered)
    );
}

#[test]
fn compact_pill_focus_rect_wakes_on_the_wings_not_only_the_notch_band() {
    use glance_core::display::NotchGeometry;

    let displays = vec![macbook_display()];
    let mut tracker = PassiveEdgeTracker::new(&displays, Some(1));
    let notch = NotchGeometry::from_display(&displays[0]);
    tracker.set_focus_rect(Some(displays[0].compact_pill_rect(notch)));

    // A wing point (x=540) is outside the 262 pt notch band but inside the 460 pt pill.
    assert_eq!(
        tracker.on_mouse_moved_top_down(540.0, 26.0),
        Some(EdgeWakeEvent::PointerEntered),
        "the left wing must expand the compact pill"
    );
    // Leaving the pill emits Left even while still inside the old notch band.
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 60.0),
        Some(EdgeWakeEvent::PointerLeft)
    );
    // The right wing is symmetric.
    assert_eq!(
        tracker.on_mouse_moved_top_down(975.0, 26.0),
        Some(EdgeWakeEvent::PointerEntered)
    );

    // Clearing the focus restores the ordinary top-edge notch band; the wing is now outside
    // it, so the tracker reports the leave instead of silently changing regions.
    tracker.set_focus_rect(None);
    assert_eq!(
        tracker.on_mouse_moved_top_down(540.0, 26.0),
        Some(EdgeWakeEvent::PointerLeft)
    );
}

#[test]
fn duplicate_pointer_samples_at_the_same_position_emit_at_most_one_crossing() {
    let displays = vec![macbook_display()];
    let mut tracker = PassiveEdgeTracker::new(&displays, Some(1));

    // Both a global and a local AppKit monitor can observe the same pointer position. Repeated
    // samples at the same coordinates must emit the crossing strictly once.
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 10.0),
        Some(EdgeWakeEvent::PointerEntered)
    );
    assert_eq!(tracker.on_mouse_moved_top_down(756.0, 10.0), None);
    assert_eq!(tracker.on_mouse_moved_top_down(756.0, 10.0), None);
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 10.0),
        None,
        "inside duplicates cannot emit a second PointerEntered"
    );

    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 500.0),
        Some(EdgeWakeEvent::PointerLeft)
    );
    assert_eq!(tracker.on_mouse_moved_top_down(756.0, 500.0), None);
    assert_eq!(tracker.on_mouse_moved_top_down(756.0, 500.0), None);
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 500.0),
        None,
        "outside duplicates cannot emit a second PointerLeft"
    );

    // One more crossing in each direction still works after the duplicate samples.
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 10.0),
        Some(EdgeWakeEvent::PointerEntered)
    );
    assert_eq!(
        tracker.on_mouse_moved_top_down(756.0, 500.0),
        Some(EdgeWakeEvent::PointerLeft)
    );
}

#[test]
fn passive_monitor_installs_guarded_global_and_local_passthrough_monitors() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/hover.rs"))
        .expect("hover.rs must be readable");
    assert!(
        source.contains("addGlobalMonitorForEventsMatchingMask_handler(mask, &block)"),
        "the passive monitor must install the global AppKit monitor through a guarded block"
    );
    assert!(
        source.contains("addLocalMonitorForEventsMatchingMask: mask,"),
        "the passive monitor must install the local AppKit monitor for when Glance is active"
    );
    assert!(
        source.contains("guarded_block1(") && source.contains("\"hover.global_monitor\""),
        "the global monitor block must be built through objc_guard::guarded_block1"
    );
    assert!(
        source.contains("guarded_block1_ret(") && source.contains("\"hover.local_monitor\""),
        "the local monitor block must be built through objc_guard::guarded_block1_ret"
    );
    assert!(
        source.contains("|event: *mut NSEvent| event"),
        "the local monitor fallback must return the event unmodified"
    );
    assert!(
        source.contains("handler: &*local_block"),
        "the local monitor block must be installed as the handler"
    );
}
