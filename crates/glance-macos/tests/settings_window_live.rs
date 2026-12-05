//! Live macOS proof that a borderless window becomes natively movable, and that the same
//! `setMovable`/`setMovableByWindowBackground` flags Glance applies on Settings creation let a
//! window be repositioned geometrically. `harness = false`, main thread, no app is launched and
//! no Glance window is touched.
//!
//! Default runs are offscreen and nonactivating, so `cargo test` does not order a visible
//! window over the user. Set `GLANCE_LIVE_GUI=1` to run the same proof on-screen while using the
//! shared focus/cursor guard.

// REG-069, REG-113: see docs/regressions.md
#[cfg(target_os = "macos")]
fn main() {
    use glance_macos::focus::capture_focus_snapshot;
    use glance_macos::window::{
        enable_settings_window_movement, move_window_by, window_frame, window_movement_flags,
    };
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSColor, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let live_gui = std::env::var_os("GLANCE_LIVE_GUI").is_some();
    let mtm = MainThreadMarker::new().expect("settings_window_live must run on macOS main thread");
    let _app = NSApplication::sharedApplication(mtm);

    // The guard is captured before creating the test window. Offscreen geometry keeps the
    // default suite invisible; `GLANCE_LIVE_GUI=1` opts into the old on-screen proof.
    let focus_before = capture_focus_snapshot();
    let origin = if live_gui {
        NSPoint::new(180.0, 180.0)
    } else {
        NSPoint::new(-1_000_000.0, -1_000_000.0)
    };
    let rect = NSRect::new(origin, NSSize::new(720.0, 500.0));
    // SAFETY: main thread; a borderless buffered NSWindow with a valid content rect.
    let window: Retained<NSWindow> = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: live main-thread window; the retained handle owns its lifetime.
    unsafe {
        window.setReleasedWhenClosed(false);
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
    }
    // `orderFrontRegardless` assigns the CGWindowID without making the window key or
    // activating this process. Offscreen, it is not visible to the user either.
    window.orderFrontRegardless();
    let number = u32::try_from(window.windowNumber())
        .ok()
        .filter(|number| *number != 0)
        .expect("borderless test window must have a CGWindowID");

    // This is the exact seam the Settings app hooks on every native creation.
    assert!(
        enable_settings_window_movement(Some(number)),
        "window number must resolve to the live borderless NSWindow"
    );
    let (movable, movable_by_background) =
        window_movement_flags(Some(number)).expect("movement flags for the live borderless window");
    assert!(
        movable,
        "borderless Settings window must be explicitly movable"
    );
    assert!(
        movable_by_background,
        "borderless Settings window must allow background movement"
    );

    // A synthetic drag geometry proof through the same live native window.
    let before = window_frame(Some(number)).expect("initial window frame");
    if !live_gui {
        assert!(
            before.0 <= -999_000.0,
            "the default settings_window_live window must stay offscreen, got {before:?}"
        );
    }
    let after = move_window_by(Some(number), 80.0, 40.0).expect("move live window");
    assert!(
        (after.0 - before.0 - 80.0).abs() < 0.5 && (after.1 - before.1 - 40.0).abs() < 0.5,
        "window must move by the requested delta: before={before:?} after={after:?}"
    );
    assert_eq!(after.2, before.2);
    assert_eq!(after.3, before.3);

    window.close();
    let focus_after = capture_focus_snapshot();
    let change = focus_after.changed_from(&focus_before);
    assert!(
        change.unchanged(),
        "settings_window_live must not change the frontmost app, key window, cursor, or Glance activation: \
         before={focus_before:?} after={focus_after:?} change={change:?}"
    );
    eprintln!(
        "settings_window_live OK: mode={} borderless_movable={movable} background_movable={movable_by_background} \
         delta=({:.1},{:.1}) focus_unchanged={} cursor={}",
        if live_gui { "live_gui" } else { "offscreen" },
        after.0 - before.0,
        after.1 - before.1,
        change.unchanged(),
        focus_after.cursor_label(),
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
