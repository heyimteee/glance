//! Live macOS passive global top-edge monitor lifecycle test (`harness = false` so it
//! executes on the real macOS main thread).

#[cfg(target_os = "macos")]
fn main() {
    use std::cell::Cell;
    use std::rc::Rc;

    use glance_macos::display::connected_displays;
    use glance_macos::hover::{EdgeWakeEvent, GlobalEdgeMonitor};
    use objc2::MainThreadMarker;

    let mtm = MainThreadMarker::new().expect("hover_live test must run on macOS main thread");
    let displays = connected_displays(mtm);
    assert!(
        !displays.is_empty(),
        "expected at least one connected NSScreen on macOS"
    );

    let primary_id = displays.iter().find(|d| d.is_primary).map(|d| d.display_id);

    let armed = Rc::new(Cell::new(0usize));
    let armed_callback = Rc::clone(&armed);
    let mut monitor = GlobalEdgeMonitor::new(mtm, displays.clone(), primary_id, move |event| {
        if matches!(event, EdgeWakeEvent::Armed { .. }) {
            armed_callback.set(armed_callback.get() + 1);
        }
    });
    assert!(!monitor.is_enabled(), "monitor starts disabled");

    // Enable -> installs AppKit global mouse monitor without requiring Accessibility permissions.
    monitor.set_enabled(true);
    assert!(
        monitor.is_enabled(),
        "NSEvent global mouse monitor must install cleanly on macOS"
    );
    assert!(
        armed.get() >= 1,
        "arming must announce whether the cursor is already inside the wake band"
    );

    // A focus change is a real tracking re-arm. It must report the current inside state, not
    // only entry: an outside cursor clears a dismissal fence and a parked inside cursor arms
    // the reveal.
    let focus_events = Rc::new(Cell::new(0usize));
    let focus_inside = Rc::new(Cell::new(None));
    let focus_events_cb = Rc::clone(&focus_events);
    let focus_inside_cb = Rc::clone(&focus_inside);
    monitor = GlobalEdgeMonitor::new(mtm, displays.clone(), primary_id, move |event| {
        if let EdgeWakeEvent::Armed { pointer_inside } = event {
            focus_events_cb.set(focus_events_cb.get() + 1);
            focus_inside_cb.set(Some(pointer_inside));
        }
    });
    monitor.set_enabled(true);
    monitor.park_test_pointer_top_down(756.0, 400.0);
    monitor.set_focus_rect(Some(glance_core::display::Rect::new(
        526.0, 0.0, 460.0, 52.0,
    )));
    assert_eq!(
        focus_inside.get(),
        Some(false),
        "an outside focus re-arm must report outside so the machine clears its fence"
    );
    monitor.park_test_pointer_top_down(756.0, 20.0);
    monitor.set_focus_rect(Some(glance_core::display::Rect::new(
        526.0, 0.0, 460.0, 52.0,
    )));
    assert_eq!(
        focus_inside.get(),
        Some(true),
        "a parked inside focus re-arm must arm the reveal"
    );
    assert!(focus_events.get() >= 2);
    monitor.set_enabled(false);

    // Idempotent re-enable, display updates, target switch, disable, and Drop teardown.
    monitor.set_enabled(true);
    monitor.set_displays(displays);
    monitor.set_target_display(primary_id);
    monitor.set_enabled(false);
    assert!(!monitor.is_enabled(), "monitor must disable cleanly");

    // Re-enable then drop to verify RAII Drop removes the monitor token safely.
    monitor.set_enabled(true);
    assert!(monitor.is_enabled());
    drop(monitor);

    eprintln!(
        "hover_live OK: global mouse/drag edge monitor installed, toggled, and dropped cleanly"
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
