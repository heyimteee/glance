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

pub use glance_core::focus::{FrontmostApp, SettingsFocusPhase, SettingsFocusSession};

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
        NSRunningApplication, NSWorkspace,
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
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    SESSION.with(|session| {
                        session.borrow_mut().user_switched();
                    });
                }));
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
        // The observer normally invalidates on the user's switch, but it is delivered on the
        // main queue and can lag a synchronous close. If Glance is not active at close, the
        // user moved on; never steal focus back.
        let ns_app = NSApplication::sharedApplication(mtm);
        if !ns_app.isActive() {
            return false;
        }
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
        ns_app.yieldActivationToApplication(&app);
        let _ = app.activateWithOptions(NSApplicationActivationOptions::empty());
        true
    }

    /// The current session phase, for the live focus harness.
    pub fn settings_focus_phase() -> SettingsFocusPhase {
        SESSION.with(|session| session.borrow().phase())
    }
}

#[cfg(target_os = "macos")]
pub use imp::{begin_settings_focus, end_settings_focus, settings_focus_phase};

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
