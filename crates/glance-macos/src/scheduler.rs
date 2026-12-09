//! AppKit main-thread deadline scheduler driving [`glance_core::scheduler::MainThreadScheduler`].
//!
//! Spawns zero OS threads and never calls `std::thread::sleep`. While any task is pending,
//! exactly one one-shot `NSTimer` is armed on `NSRunLoop::mainRunLoop()` in
//! `NSRunLoopCommonModes` for the earliest live deadline. When the last task fires, is
//! cancelled, or is invalidated by a scope bump, that timer is invalidated and cleared so
//! idle wakeups stay at zero.
//!
//! Every scheduled callback runs inside [`crate::objc_guard::guarded_void`] so a Rust panic
//! can never unwind across the AppKit timer frame.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub use glance_core::scheduler::{Generation, ScheduleKey, ScheduleScope, ScheduleToken};

static NEXT_SCOPE_ID: AtomicU64 = AtomicU64::new(1);

/// Allocates a fresh unique [`ScheduleScope`] for one window or subsystem lifetime.
pub fn alloc_scope() -> ScheduleScope {
    let id = NEXT_SCOPE_ID.fetch_add(1, Ordering::Relaxed);
    ScheduleScope::new(id)
}

/// Number of OS threads spawned by this scheduler (invariant: always zero).
pub const fn spawned_threads() -> u64 {
    0
}

/// Schedules an anonymous callback to run on the main thread after `delay` under `scope`.
///
/// A `Duration::ZERO` delay runs on the next run-loop turn (never synchronously inside the
/// caller's turn).
pub fn schedule_after(
    delay: Duration,
    scope: ScheduleScope,
    callback: impl FnOnce() + 'static,
) -> ScheduleToken {
    imp::schedule_after(delay, scope, callback)
}

/// Schedules an anonymous callback for the next main run-loop turn under `scope`.
pub fn schedule_next_turn(
    scope: ScheduleScope,
    callback: impl FnOnce() + 'static,
) -> ScheduleToken {
    imp::schedule_after(Duration::ZERO, scope, callback)
}

/// Schedules a keyed callback under `(scope, key)` after `delay`, cancelling and immediately
/// dropping any prior pending callback with the same `(scope, key)`.
pub fn schedule_keyed_after(
    delay: Duration,
    scope: ScheduleScope,
    key: ScheduleKey,
    callback: impl FnOnce() + 'static,
) -> ScheduleToken {
    imp::schedule_keyed_after(delay, scope, key, callback)
}

/// Schedules a keyed callback under `(scope, key)` for the next main run-loop turn,
/// replacing any prior pending callback with the same `(scope, key)`.
pub fn schedule_keyed_next_turn(
    scope: ScheduleScope,
    key: ScheduleKey,
    callback: impl FnOnce() + 'static,
) -> ScheduleToken {
    imp::schedule_keyed_after(Duration::ZERO, scope, key, callback)
}

/// Cancels one scheduled callback by its [`ScheduleToken`], dropping it immediately.
pub fn cancel(token: ScheduleToken) -> bool {
    imp::cancel(token)
}

/// Cancels the pending keyed callback for `(scope, key)`, dropping it immediately.
pub fn cancel_key(scope: ScheduleScope, key: ScheduleKey) -> bool {
    imp::cancel_key(scope, key)
}

/// Bumps `scope`'s generation fence and immediately drops all pending callbacks in `scope`.
///
/// No stale callback scheduled before this call can ever run.
pub fn invalidate_scope(scope: ScheduleScope) -> Generation {
    imp::invalidate_scope(scope)
}

/// True when `token` still refers to a live pending callback.
pub fn has_pending(token: ScheduleToken) -> bool {
    imp::has_pending(token)
}

/// True when `(scope, key)` currently has a live pending callback.
pub fn has_pending_key(scope: ScheduleScope, key: ScheduleKey) -> bool {
    imp::has_pending_key(scope, key)
}

/// Total number of live pending callbacks across all scopes.
pub fn pending_count() -> usize {
    imp::pending_count()
}

/// True when the single backing `NSTimer` is currently armed on the main run loop.
pub fn has_armed_timer() -> bool {
    imp::has_armed_timer()
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    use glance_core::diag::{self, Level};
    use glance_core::scheduler::{
        Generation, MainThreadScheduler, ScheduleKey, ScheduleScope, ScheduleToken,
    };
    use objc2::rc::Retained;
    use objc2::runtime::NSObjectProtocol;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_foundation::{NSObject, NSRunLoop, NSRunLoopCommonModes, NSTimer};

    type Task = Box<dyn FnOnce() + 'static>;

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceSchedulerTimerTarget"]
        struct SchedulerTimerTarget;

        unsafe impl NSObjectProtocol for SchedulerTimerTarget {}

        impl SchedulerTimerTarget {
            #[unsafe(method(fire:))]
            fn fire(&self, _timer: &NSTimer) {
                crate::objc_guard::guarded_void("scheduler.fire", || {
                    pump_main_thread();
                });
            }
        }
    );

    impl SchedulerTimerTarget {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(());
            // SAFETY: Initializing an allocated `NSObject` subclass on the main thread.
            unsafe { msg_send![super(this), init] }
        }
    }

    struct DriverState {
        epoch: Instant,
        scheduler: MainThreadScheduler<Task>,
        armed_timer: Option<Retained<NSTimer>>,
        armed_deadline: Option<Duration>,
        target: Option<Retained<SchedulerTimerTarget>>,
    }

    impl DriverState {
        fn new() -> Self {
            Self {
                epoch: Instant::now(),
                scheduler: MainThreadScheduler::new(),
                armed_timer: None,
                armed_deadline: None,
                target: None,
            }
        }

        fn now(&self) -> Duration {
            self.epoch.elapsed()
        }
    }

    thread_local! {
        static DRIVER: RefCell<Option<DriverState>> = const { RefCell::new(None) };
    }

    fn with_driver<R>(f: impl FnOnce(&mut DriverState) -> R) -> R {
        DRIVER.with(|slot| {
            let mut guard = slot.borrow_mut();
            let state = guard.get_or_insert_with(DriverState::new);
            f(state)
        })
    }

    fn sync_timer(state: &mut DriverState, mtm: MainThreadMarker) {
        let Some(due) = state.scheduler.next_deadline() else {
            if let Some(timer) = state.armed_timer.take() {
                timer.invalidate();
            }
            state.armed_deadline = None;
            return;
        };

        if state.armed_timer.is_some() && state.armed_deadline == Some(due) {
            return;
        }

        if let Some(timer) = state.armed_timer.take() {
            timer.invalidate();
        }

        let interval = due.saturating_sub(state.now()).as_secs_f64();
        let target = state
            .target
            .get_or_insert_with(|| SchedulerTimerTarget::new(mtm));
        // SAFETY: `target` is a live main-thread `SchedulerTimerTarget` whose `fire:` selector
        // is declared above; the timer is non-repeating and added to the main run loop in
        // `NSRunLoopCommonModes` so callbacks run during normal and menu-tracking modes.
        let timer = unsafe {
            NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                interval,
                target,
                sel!(fire:),
                None,
                false,
            )
        };
        // SAFETY: `timer` is valid and `NSRunLoopCommonModes` is a valid Foundation mode.
        unsafe {
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
        state.armed_timer = Some(timer);
        state.armed_deadline = Some(due);
    }

    fn pump_main_thread() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let (now, watermark) = with_driver(|state| {
            // The one-shot NSTimer that invoked `fire:` has already expired.
            state.armed_timer = None;
            state.armed_deadline = None;
            (state.now(), state.scheduler.begin_turn())
        });

        loop {
            let next = with_driver(|state| state.scheduler.pop_next_due(now, watermark));
            let Some(task) = next else {
                break;
            };
            crate::objc_guard::guarded_void("scheduler.task", task);
        }

        with_driver(|state| {
            sync_timer(state, mtm);
        });
    }

    pub fn schedule_after(
        delay: Duration,
        scope: ScheduleScope,
        callback: impl FnOnce() + 'static,
    ) -> ScheduleToken {
        let Some(mtm) = MainThreadMarker::new() else {
            diag::event(Level::Error, "scheduler.off_main")
                .field("op", "schedule_after")
                .field("scope", scope.raw())
                .emit();
            return ScheduleToken::INERT;
        };
        with_driver(|state| {
            let now = state.now();
            let token = state
                .scheduler
                .schedule_after(scope, now, delay, Box::new(callback));
            sync_timer(state, mtm);
            token
        })
    }

    pub fn schedule_keyed_after(
        delay: Duration,
        scope: ScheduleScope,
        key: ScheduleKey,
        callback: impl FnOnce() + 'static,
    ) -> ScheduleToken {
        let Some(mtm) = MainThreadMarker::new() else {
            diag::event(Level::Error, "scheduler.off_main")
                .field("op", "schedule_keyed_after")
                .field("scope", scope.raw())
                .field("key", key.as_str())
                .emit();
            return ScheduleToken::INERT;
        };
        with_driver(|state| {
            let now = state.now();
            let token =
                state
                    .scheduler
                    .schedule_keyed_after(scope, key, now, delay, Box::new(callback));
            sync_timer(state, mtm);
            token
        })
    }

    pub fn cancel(token: ScheduleToken) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        with_driver(|state| {
            let removed = state.scheduler.cancel(token);
            sync_timer(state, mtm);
            removed
        })
    }

    pub fn cancel_key(scope: ScheduleScope, key: ScheduleKey) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        with_driver(|state| {
            let removed = state.scheduler.cancel_key(scope, key);
            sync_timer(state, mtm);
            removed
        })
    }

    pub fn invalidate_scope(scope: ScheduleScope) -> Generation {
        let Some(mtm) = MainThreadMarker::new() else {
            return Generation::INITIAL;
        };
        with_driver(|state| {
            let generation = state.scheduler.invalidate_scope(scope);
            sync_timer(state, mtm);
            generation
        })
    }

    pub fn has_pending(token: ScheduleToken) -> bool {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        with_driver(|state| state.scheduler.has_pending(token))
    }

    pub fn has_pending_key(scope: ScheduleScope, key: ScheduleKey) -> bool {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        with_driver(|state| state.scheduler.has_pending_key(scope, key))
    }

    pub fn pending_count() -> usize {
        if MainThreadMarker::new().is_none() {
            return 0;
        }
        with_driver(|state| state.scheduler.pending_count())
    }

    pub fn has_armed_timer() -> bool {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        with_driver(|state| state.armed_timer.is_some())
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::time::Duration;

    use glance_core::scheduler::{Generation, ScheduleKey, ScheduleScope, ScheduleToken};

    pub fn schedule_after(
        _delay: Duration,
        _scope: ScheduleScope,
        _callback: impl FnOnce() + 'static,
    ) -> ScheduleToken {
        ScheduleToken::INERT
    }

    pub fn schedule_keyed_after(
        _delay: Duration,
        _scope: ScheduleScope,
        _key: ScheduleKey,
        _callback: impl FnOnce() + 'static,
    ) -> ScheduleToken {
        ScheduleToken::INERT
    }

    pub fn cancel(_token: ScheduleToken) -> bool {
        false
    }

    pub fn cancel_key(_scope: ScheduleScope, _key: ScheduleKey) -> bool {
        false
    }

    pub fn invalidate_scope(_scope: ScheduleScope) -> Generation {
        Generation::INITIAL
    }

    pub fn has_pending(_token: ScheduleToken) -> bool {
        false
    }

    pub fn has_pending_key(_scope: ScheduleScope, _key: ScheduleKey) -> bool {
        false
    }

    pub fn pending_count() -> usize {
        0
    }

    pub fn has_armed_timer() -> bool {
        false
    }
}
