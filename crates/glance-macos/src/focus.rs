//! Focus evidence and debug/harness activation helpers for Settings.
//!
//! Settings ships as a non-activating `NSPanel`: opening it keeps the user's app frontmost,
//! and closing it neither activates Glance nor restores a previously captured app. This module
//! therefore holds no focus session and performs no activation on close. It provides the focus
//! snapshot the release gate compares before/after every stage, plus the activation helpers the
//! gate and the debug activation modes use.
//!
//! Zero polling, threads or timers.

pub use glance_core::focus::{CursorPosition, FocusSnapshot, FrontmostApp};

#[cfg(target_os = "macos")]
mod imp {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSEvent, NSRunningApplication, NSWorkspace,
    };
    use objc2_foundation::NSString;

    use super::*;

    fn bundle_id(app: &NSRunningApplication) -> Option<String> {
        app.bundleIdentifier()
            .map(|id: objc2::rc::Retained<NSString>| id.to_string())
    }

    /// Activates another app by bundle id from the main thread (gate setup: put the repo peer
    /// in front before opening Settings). Never used by product code.
    pub fn activate_bundle(bundle_id: &str) -> bool {
        let Some(_mtm) = MainThreadMarker::new() else {
            return false;
        };
        let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str(bundle_id),
        );
        let Some(app) = apps.iter().next() else {
            return false;
        };
        app.activateWithOptions(NSApplicationActivationOptions::empty())
    }

    /// Activates Glance for a user-initiated Settings open in a debug activation mode.
    ///
    /// `NSApplication.activate()` is cooperative and is declined when no other app yields to a
    /// menu-bar (accessory) app, so the Settings window would never become key. The documented
    /// escape hatch for agent apps is `activateIgnoringOtherApps(true)`. The shipped
    /// non-activating panel never calls this; only `GLANCE_SETTINGS_ACTIVATION_DEBUG=immediate`
    /// (the gate/A-B path) and `after-menu` reach it.
    pub fn activate_settings_app() -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        app.isActive()
    }

    /// Captures the frontmost app, Glance's key window, cursor, and activation state.
    ///
    /// Must run on the AppKit main thread (the release gate and live tests call it from the Rune
    /// UI thread). A background thread gets a default snapshot rather than touching AppKit.
    pub fn capture_focus_snapshot() -> FocusSnapshot {
        let Some(mtm) = MainThreadMarker::new() else {
            return FocusSnapshot::default();
        };
        let workspace = NSWorkspace::sharedWorkspace();
        let frontmost = workspace
            .frontmostApplication()
            .map(|app| FrontmostApp::new(app.processIdentifier(), bundle_id(&app)));
        let key_window = NSApplication::sharedApplication(mtm)
            .keyWindow()
            .map(|window| window.windowNumber())
            .and_then(|number| u32::try_from(number).ok())
            .filter(|number| *number != 0);
        let cursor = NSEvent::mouseLocation();
        FocusSnapshot::new(
            frontmost,
            key_window,
            CursorPosition::new(cursor.x, cursor.y),
            NSApplication::sharedApplication(mtm).isActive(),
        )
    }
}

#[cfg(target_os = "macos")]
pub use imp::{activate_bundle, activate_settings_app, capture_focus_snapshot};

#[cfg(not(target_os = "macos"))]
pub fn activate_bundle(_bundle_id: &str) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn activate_settings_app() -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn capture_focus_snapshot() -> FocusSnapshot {
    FocusSnapshot::default()
}
