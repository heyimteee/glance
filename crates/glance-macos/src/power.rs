//! Event-driven macOS system sleep and wake observer (`#118`).
//!
//! Subscribes to `NSWorkspaceWillSleepNotification` and `NSWorkspaceDidWakeNotification` on
//! `NSWorkspace::sharedWorkspace().notificationCenter()` (note: macOS posts power lifecycle
//! notifications to the workspace notification center, **not** `NSNotificationCenter.defaultCenter`).
//!
//! Every Objective-C callback runs inside [`crate::objc_guard::guarded_void`] so no Rust panic
//! can unwind into AppKit, and both observer tokens are unregistered cleanly on `Drop`.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_core::display::{DisplayFullscreenState, DisplayGeometry};
use glance_core::platform::PlatformEvent;

/// Shared sink delivering power lifecycle [`PlatformEvent`]s into the application loop.
pub type EventSink = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

/// Fresh main-thread snapshot of connected displays, active display UUID, and full-screen
/// states captured during post-wake display reconciliation.
#[derive(Clone, Debug, PartialEq)]
pub struct WakeDisplaySnapshot {
    pub displays: Vec<DisplayGeometry>,
    pub active_display_uuid: Option<String>,
    pub fullscreen_states: Vec<DisplayFullscreenState>,
}

/// Current Unix wall-clock timestamp in seconds (clamped to `0` if before epoch).
pub fn current_wall_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or(0)
}

/// Monotonic continuous-clock timestamp in seconds that advances across system sleep.
///
/// On macOS, `std::time::Instant` uses `mach_absolute_time` (which pauses during sleep),
/// whereas `CLOCK_MONOTONIC` advances across sleep intervals. On non-macOS targets, falls
/// back to wall-clock seconds for unit testing.
pub fn current_continuous_secs() -> f64 {
    #[cfg(target_os = "macos")]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `CLOCK_MONOTONIC` is a valid Darwin clock identifier and `&mut ts` is a
        // valid writable `libc::timespec`.
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        if rc == 0 {
            return ts.tv_sec as f64 + (ts.tv_nsec as f64) * 1e-9;
        }
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ptr::NonNull;
    use std::sync::Arc;

    use block2::RcBlock;
    use glance_core::platform::PlatformEvent;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceWillSleepNotification,
    };
    use objc2_foundation::{NSNotification, NSObjectProtocol, NSOperationQueue};

    use super::{EventSink, WakeDisplaySnapshot, current_continuous_secs, current_wall_epoch_secs};

    /// RAII observer for `NSWorkspaceWillSleepNotification` and `NSWorkspaceDidWakeNotification`.
    ///
    /// Both notifications are observed on `NSWorkspace::sharedWorkspace().notificationCenter()`
    /// on the main operation queue and removed from that same notification center on `Drop`.
    pub struct PowerObserver {
        will_sleep_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
        did_wake_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl PowerObserver {
        /// Starts observing system sleep and wake notifications on the main operation queue.
        pub fn new(_mtm: MainThreadMarker, sink: EventSink) -> Self {
            let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
            let queue = NSOperationQueue::mainQueue();

            let sleep_sink = Arc::clone(&sink);
            let will_sleep_block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
                crate::objc_guard::guarded_void("power.will_sleep", || {
                    sleep_sink(PlatformEvent::SystemWillSleep {
                        now: current_continuous_secs(),
                    });
                });
            });

            let wake_sink = sink;
            let did_wake_block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
                crate::objc_guard::guarded_void("power.did_wake", || {
                    wake_sink(PlatformEvent::SystemDidWake {
                        now: current_continuous_secs(),
                        wall_epoch_secs: current_wall_epoch_secs(),
                    });
                });
            });

            // SAFETY: `NSWorkspaceWillSleepNotification` and `NSWorkspaceDidWakeNotification`
            // are static AppKit notification name constants; each
            // `addObserverForName_object_queue_usingBlock` call copies its block and returns
            // an opaque observer token removed from `workspace_center` in `Drop`.
            let (will_sleep_token, did_wake_token) = unsafe {
                let sleep_tok = workspace_center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceWillSleepNotification),
                    None,
                    Some(&queue),
                    &will_sleep_block,
                );
                let wake_tok = workspace_center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidWakeNotification),
                    None,
                    Some(&queue),
                    &did_wake_block,
                );
                (sleep_tok, wake_tok)
            };

            Self {
                will_sleep_token,
                did_wake_token,
            }
        }
    }

    impl Drop for PowerObserver {
        fn drop(&mut self) {
            let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
            // SAFETY: Both tokens were returned by `addObserverForName_object_queue_usingBlock`
            // on `NSWorkspace::sharedWorkspace().notificationCenter()` and have not been
            // removed yet.
            unsafe {
                workspace_center.removeObserver(self.will_sleep_token.as_ref());
                workspace_center.removeObserver(self.did_wake_token.as_ref());
            }
        }
    }

    /// Convenience main-thread installer so `objc2` types never leak across the crate seam.
    pub fn install_power_observer(sink: EventSink) -> Option<PowerObserver> {
        MainThreadMarker::new().map(|mtm| PowerObserver::new(mtm, sink))
    }

    /// Captures fresh connected displays, active display UUID, and full-screen Spaces on the
    /// main thread for post-wake display reconciliation.
    pub fn current_display_snapshot() -> Option<WakeDisplaySnapshot> {
        let mtm = MainThreadMarker::new()?;
        Some(WakeDisplaySnapshot {
            displays: crate::display::connected_displays(mtm),
            active_display_uuid: crate::display::active_display_uuid(mtm),
            fullscreen_states: crate::fullscreen::query_fullscreen_states(mtm),
        })
    }
}

#[cfg(target_os = "macos")]
pub use imp::{PowerObserver, current_display_snapshot, install_power_observer};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_and_continuous_clocks_return_finite_non_negative_timestamps() {
        let wall = current_wall_epoch_secs();
        let continuous = current_continuous_secs();
        assert!(wall >= 0);
        assert!(continuous.is_finite());
        assert!(continuous >= 0.0);
    }
}
