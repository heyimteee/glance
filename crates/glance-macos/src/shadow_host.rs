//! Neutral shadow-mode helpers for the dev-only `glance-harness` binary (ADR 0009).
//!
//! This library surface reads no environment variables and is called only by
//! `glance-harness`. Shipped `glance-app` carries no `STAGE_SHADOW*` reads or harness flags.

use std::ffi::CStr;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSWindow, NSWindowCollectionBehavior,
};
use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};

static TERMINATION_REQUESTED: AtomicBool = AtomicBool::new(false);
static ACTIVE_SHADOW_ENABLED: AtomicBool = AtomicBool::new(false);
static ACTIVE_SHADOW_LEVEL: AtomicI32 = AtomicI32::new(0);
static INSTALL_TERMINATION: Once = Once::new();

/// Sets (or clears) the neutral in-process shadow level used by Settings and overlay
/// configuration. No environment variables are read; production defaults to `None`.
pub fn set_active_shadow_level(level: Option<i32>) {
    match level {
        Some(level) => {
            ACTIVE_SHADOW_LEVEL.store(level, Ordering::SeqCst);
            ACTIVE_SHADOW_ENABLED.store(true, Ordering::SeqCst);
        }
        None => {
            ACTIVE_SHADOW_ENABLED.store(false, Ordering::SeqCst);
        }
    }
}

/// The active in-process shadow window level, if shadow mode is enabled.
pub fn active_shadow_level() -> Option<i32> {
    if ACTIVE_SHADOW_ENABLED.load(Ordering::SeqCst) {
        Some(ACTIVE_SHADOW_LEVEL.load(Ordering::SeqCst))
    } else {
        None
    }
}

/// Returns `(kCGDesktopWindowLevel, kCGMinimumWindowLevel)`.
pub fn shadow_band_levels() -> (i32, i32) {
    (
        CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey),
        CGWindowLevelForKey(CGWindowLevelKey::MinimumWindowLevelKey),
    )
}

/// Sets the application activation policy to `.accessory` without ever activating it.
pub fn configure_shadow_app_policy() {
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
}

/// Places a window below the desktop wallpaper, mouse-transparent, stationary and excluded from
/// app switching; it is ordered in without becoming key, main or frontmost.
pub fn configure_shadow_window(window: &NSWindow, level: i32) {
    window.setLevel(level as isize);
    window.setIgnoresMouseEvents(true);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::CanJoinAllSpaces,
    );
    window.orderFrontRegardless();
}

/// Convenience for `glance-harness`: resolves a live window by number on the main thread and
/// applies [`configure_shadow_window`]. Returns `false` when no main-thread window matches.
pub fn configure_shadow_window_by_number(window_number: Option<u32>, level: i32) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(window_number) = window_number else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(window) = app.windowWithWindowNumber(window_number as isize) else {
        return false;
    };
    configure_shadow_window(&window, level);
    true
}

/// Closes every open window owned by the harness application. Must run on the main thread.
pub fn close_shadow_windows() -> usize {
    let Some(mtm) = MainThreadMarker::new() else {
        return 0;
    };
    let app = NSApplication::sharedApplication(mtm);
    let windows = app.windows();
    let mut closed = 0;
    for index in 0..windows.count() {
        let window = windows.objectAtIndex(index);
        window.close();
        closed += 1;
    }
    closed
}

/// Fails closed if any loaded dyld image is the virtual-session injection dylib.
#[allow(deprecated)]
pub fn verify_no_vsession_dylib() -> Result<(), String> {
    // SAFETY: `_dyld_image_count` is a read-only dyld query valid for the process lifetime.
    let count = unsafe { libc::_dyld_image_count() };
    for index in 0..count {
        // SAFETY: `index < _dyld_image_count()`; the returned pointer is either null or a
        // NUL-terminated path owned by dyld for the process lifetime.
        let name = unsafe { libc::_dyld_get_image_name(index) };
        if name.is_null() {
            continue;
        }
        // SAFETY: a non-null `_dyld_get_image_name` result points to a NUL-terminated C string.
        let path = unsafe { CStr::from_ptr(name) }.to_string_lossy();
        if path.to_ascii_lowercase().contains("vsession") {
            return Err(format!("forbidden virtual-session dylib loaded: {path}"));
        }
    }
    Ok(())
}

extern "C" fn request_termination(_signal: libc::c_int) {
    TERMINATION_REQUESTED.store(true, Ordering::SeqCst);
}

/// Installs `SIGTERM`/`SIGINT` handlers that set a static flag checked by the harness loop.
pub fn install_termination_flag() -> &'static AtomicBool {
    INSTALL_TERMINATION.call_once(|| {
        // SAFETY: `request_termination` only stores to an AtomicBool, and `libc::signal`
        // installs that handler for the process lifetime on the main thread before the loop.
        unsafe {
            let handler = request_termination as *const () as libc::sighandler_t;
            let _ = libc::signal(libc::SIGTERM, handler);
            let _ = libc::signal(libc::SIGINT, handler);
        }
    });
    &TERMINATION_REQUESTED
}
