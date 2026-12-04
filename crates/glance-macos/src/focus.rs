//! Native Settings activation handoff for the focus-session state machine.
//!
//! Settings is a normal activating `NSWindow`: opening it makes Glance active, and closing it
//! should hand activation back to the app the user came from. The *decision* lives in
//! [`glance_core::focus`]; this adapter captures the frontmost app, invalidates the capture when
//! macOS reports that Glance resigned active (the user switched), and performs the macOS 14
//! cooperative restore (`yieldActivation` followed by the previous app's `activate`).
//!
//! Never uses `activate(ignoringOtherApps:)`. Zero polling, threads or timers: one notification
//! observer and a small main-thread state cell.

pub use glance_core::focus::{
    CursorPosition, FocusSnapshot, FrontmostApp, SettingsFocusPhase, SettingsFocusSession,
};

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::panic::AssertUnwindSafe;
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSApplicationDidResignActiveNotification,
        NSEvent, NSRunningApplication, NSWorkspace,
    };
    use objc2_foundation::NSObjectProtocol;
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue, NSString};

    use super::*;

    thread_local! {
        static SESSION: RefCell<SettingsFocusSession> = const { RefCell::new(SettingsFocusSession::new()) };
        static OBSERVER: RefCell<Option<objc2::rc::Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
            const { RefCell::new(None) };
    }

    fn bundle_id(app: &NSRunningApplication) -> Option<String> {
        app.bundleIdentifier()
            .map(|id: objc2::rc::Retained<NSString>| id.to_string())
    }

    /// Installs the one resign-active observer for this thread. Idempotent.
    fn install_observer() {
        OBSERVER.with(|slot| {
            if slot.borrow().is_some() {
                return;
            }
            let center = NSNotificationCenter::defaultCenter();
            let queue = NSOperationQueue::mainQueue();
            let block = RcBlock::new(|_notification: NonNull<NSNotification>| {
                // A user switched to another app while Settings was open. Invalidate the
                // restore target; a close from here on must never steal focus back. Guard the
                // Rust state update against a panic crossing the Objective-C boundary.
                drop(std::panic::catch_unwind(AssertUnwindSafe(|| {
                    SESSION.with(|session| {
                        session.borrow_mut().user_switched();
                    });
                })));
            });
            // SAFETY: `NSApplicationDidResignActiveNotification` is a static AppKit
            // notification name constant, and `addObserverForName_object_queue_usingBlock`
            // copies the provided block and returns an opaque observer token retained in the
            // thread-local cell for the process lifetime.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSApplicationDidResignActiveNotification),
                    None,
                    Some(&queue),
                    &block,
                )
            };
            *slot.borrow_mut() = Some(token);
        });
    }

    /// Captures the app that was frontmost *before* Settings activates.
    ///
    /// Returns whether a restore target was captured. Glance itself (a re-focus while Settings
    /// is already frontmost), an unknown frontmost app, or running off the main thread captures
    /// nothing and leaves any existing session untouched.
    pub fn begin_settings_focus() -> bool {
        let Some(_mtm) = MainThreadMarker::new() else {
            return false;
        };
        install_observer();
        let frontmost = NSWorkspace::sharedWorkspace().frontmostApplication();
        let target = frontmost
            .filter(|app| app.processIdentifier() != std::process::id() as i32)
            .map(|app| FrontmostApp::new(app.processIdentifier(), bundle_id(&app)));
        SESSION.with(|session| session.borrow_mut().begin(target))
    }

    /// Restores the captured app on Settings close with macOS 14 cooperative activation.
    ///
    /// Returns whether an activation was requested. No session, a user switch, a quit app, or
    /// a recycled pid/bundle mismatch restores nothing.
    pub fn end_settings_focus() -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(previous) = SESSION.with(|session| session.borrow_mut().closed()) else {
            return false;
        };
        let Some(app) =
            NSRunningApplication::runningApplicationWithProcessIdentifier(previous.pid())
        else {
            return false;
        };
        match (previous.bundle_id(), bundle_id(&app)) {
            (Some(expected), Some(actual)) if expected != actual => return false,
            (Some(_), None) => return false,
            _ => {}
        }
        // Cooperative activation: yield to the previous app first, then ask it to activate.
        // Never `activate(ignoringOtherApps:)`; that would override the user's choice.
        let ns_app = NSApplication::sharedApplication(mtm);
        ns_app.yieldActivationToApplication(&app);
        let _ = app.activateWithOptions(NSApplicationActivationOptions::empty());
        true
    }

    /// Activates the repo-owned peer by bundle id from the main thread (gate setup: put the
    /// test peer in front before opening Settings). Never used by product code.
    pub fn activate_bundle(bundle_id: &str) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let _ = mtm;
        use objc2_foundation::NSString;
        let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str(bundle_id),
        );
        let Some(app) = apps.iter().next() else {
            return false;
        };
        app.activateWithOptions(NSApplicationActivationOptions::empty())
    }

    /// Activates Glance for a user-initiated Settings open.
    ///
    /// `NSApplication.activate()` is cooperative and is declined when no other app yields to a
    /// menu-bar (accessory) app, so the Settings window would never become key. The documented
    /// escape hatch for agent apps is `activateIgnoringOtherApps(true)`. This must only run for
    /// a user gesture (status-menu item, notch click), never for background/harness opens.
    pub fn activate_settings_app() -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        app.isActive()
    }

    /// The current session phase, for the live focus harness.
    pub fn settings_focus_phase() -> SettingsFocusPhase {
        SESSION.with(|session| session.borrow().phase())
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
pub use imp::{
    activate_bundle, activate_settings_app, begin_settings_focus, capture_focus_snapshot,
    end_settings_focus, settings_focus_phase,
};

#[cfg(not(target_os = "macos"))]
pub fn activate_bundle(_bundle_id: &str) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn activate_settings_app() -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn begin_settings_focus() -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn end_settings_focus() -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn settings_focus_phase() -> SettingsFocusPhase {
    SettingsFocusPhase::Idle
}

#[cfg(not(target_os = "macos"))]
pub fn capture_focus_snapshot() -> FocusSnapshot {
    FocusSnapshot::default()
}
