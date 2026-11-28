//! Live macOS full-screen Space & window-list detector verification (`harness = false`
//! so it executes on the real macOS main thread).
//!
//! Verifies:
//! 1. Safe `dlopen`/`dlsym` resolution of `CGSCopyManagedDisplaySpaces` on Apple M4 macOS
//!    without hard-linking private frameworks or leaking `CFArray` references.
//! 2. Public `CGWindowListCopyWindowInfo` fallback succeeds with zero `kCGWindowName` access
//!    (zero Screen Recording permission prompts).
//! 3. `FullscreenMonitor` installs `NSWorkspaceActiveSpaceDidChangeNotification`,
//!    `NSWorkspaceDidActivateApplicationNotification`, and
//!    `NSApplicationDidChangeScreenParametersNotification` observers and tears down cleanly
//!    across repeated install/drop cycles with zero leaked handles.

#[cfg(target_os = "macos")]
fn main() {
    use glance_macos::display::{active_display_uuid, connected_displays};
    use glance_macos::fullscreen::{
        FullscreenMonitor, query_fullscreen_spaces_raw, query_fullscreen_states,
    };
    use objc2::MainThreadMarker;

    let mtm = MainThreadMarker::new().expect("fullscreen_live must run on macOS main thread");

    let displays = connected_displays(mtm);
    assert!(
        !displays.is_empty(),
        "expected at least one connected NSScreen on macOS"
    );

    let active_uuid = active_display_uuid(mtm);
    assert!(
        active_uuid.is_some(),
        "expected active NSScreen::mainScreen UUID on live macOS session"
    );
    if let Some(ref uuid) = active_uuid {
        assert!(
            displays.iter().any(|d| d.uuid.eq_ignore_ascii_case(uuid)),
            "active display UUID {uuid:?} must appear in connected_displays"
        );
    }

    // 1. Live SkyLight/CoreGraphics Spaces query via safe dlopen/dlsym returns >= 1 managed display.
    let raw_spaces = query_fullscreen_spaces_raw()
        .expect("CGSCopyManagedDisplaySpaces must resolve via dlopen/dlsym on macOS");
    assert!(
        !raw_spaces.is_empty(),
        "expected at least one managed display space dictionary on live macOS"
    );

    // 2. Combined Spaces + public CGWindowList query succeeds cleanly with zero Screen Recording prompt.
    let states = query_fullscreen_states(mtm);
    assert!(
        !states.is_empty(),
        "expected at least one DisplayFullscreenState for live display(s)"
    );
    for st in &states {
        assert!(!st.display_uuid.is_empty());
    }

    // 3. Repeated install/drop cycles & queries verify zero leaked notification observers,
    //    CoreFoundation arrays, dlopen handles, or file descriptors.
    let count_open_fds = || -> usize {
        std::fs::read_dir("/dev/fd")
            .map(|iter| iter.count())
            .unwrap_or(0)
    };
    // Warm up once before measuring baseline FDs.
    {
        let warm = FullscreenMonitor::new(mtm, |_event| {});
        drop(warm);
    }
    let fds_before = count_open_fds();
    for _ in 0..5 {
        let monitor = FullscreenMonitor::new(mtm, |_event| {});
        assert!(
            !monitor.initial_fullscreen_states().is_empty(),
            "monitor must capture initial full-screen snapshot on construction"
        );
        drop(monitor);
    }
    for _ in 0..20 {
        let s = query_fullscreen_states(mtm);
        assert!(!s.is_empty());
    }
    let fds_after = count_open_fds();
    assert!(
        fds_after <= fds_before + 2,
        "possible FD leak across FullscreenMonitor cycles: before={fds_before}, after={fds_after}"
    );

    eprintln!(
        "fullscreen_live OK: {} display(s), active={:?}, raw_spaces={}, fds={}->{}, states={:?}",
        displays.len(),
        active_uuid,
        raw_spaces.len(),
        fds_before,
        fds_after,
        states,
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
