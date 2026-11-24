//! Live macOS passive global top-edge monitor lifecycle test (`harness = false` so it
//! executes on the real macOS main thread).

#[cfg(target_os = "macos")]
fn main() {
    use glance_macos::display::connected_displays;
    use glance_macos::hover::GlobalEdgeMonitor;
    use objc2::MainThreadMarker;

    let mtm = MainThreadMarker::new().expect("hover_live test must run on macOS main thread");
    let displays = connected_displays(mtm);
    assert!(
        !displays.is_empty(),
        "expected at least one connected NSScreen on macOS"
    );

    let primary_id = displays.iter().find(|d| d.is_primary).map(|d| d.display_id);

    let mut monitor = GlobalEdgeMonitor::new(mtm, displays.clone(), primary_id, |_event| {});
    assert!(!monitor.is_enabled(), "monitor starts disabled");

    // Enable -> installs AppKit global mouse monitor without requiring Accessibility permissions.
    monitor.set_enabled(true);
    assert!(
        monitor.is_enabled(),
        "NSEvent global mouse monitor must install cleanly on macOS"
    );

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
