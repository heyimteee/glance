//! Live macOS proof that a borderless window becomes natively movable, and that the same
//! `setMovable`/`setMovableByWindowBackground` flags Glance applies on Settings creation let a
//! window be repositioned geometrically. `harness = false`, main thread, no app is launched and
//! no Glance window is touched.

#[cfg(target_os = "macos")]
fn main() {
    use glance_macos::window::{
        enable_settings_window_movement, move_window_by, window_frame, window_movement_flags,
    };
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSColor, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let mtm = MainThreadMarker::new().expect("settings_window_live must run on macOS main thread");
    let _app = NSApplication::sharedApplication(mtm);

    let rect = NSRect::new(NSPoint::new(180.0, 180.0), NSSize::new(720.0, 500.0));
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
    let after = move_window_by(Some(number), 80.0, 40.0).expect("move live window");
    assert!(
        (after.0 - before.0 - 80.0).abs() < 0.5 && (after.1 - before.1 - 40.0).abs() < 0.5,
        "window must move by the requested delta: before={before:?} after={after:?}"
    );
    assert_eq!(after.2, before.2);
    assert_eq!(after.3, before.3);

    window.close();
    eprintln!(
        "settings_window_live OK: borderless_movable={movable} background_movable={movable_by_background} delta=({:.1},{:.1})",
        after.0 - before.0,
        after.1 - before.1
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
