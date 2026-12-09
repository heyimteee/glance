//! Interface tests for the pure main-thread deadline scheduler (#113) and structural guards
//! confirming Settings no longer spawns OS threads or uses `performSelector:afterDelay:` for
//! deferred UI steps.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use glance_core::scheduler::{
    Generation, MainThreadScheduler, ScheduleKey, ScheduleScope, ScheduleToken,
};

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|dir| dir.parent())
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn idle_scheduler_has_no_deadline_or_pending_tasks() {
    let mut scheduler: MainThreadScheduler<&'static str> = MainThreadScheduler::new();
    assert!(scheduler.is_empty());
    assert_eq!(scheduler.pending_count(), 0);
    assert_eq!(scheduler.next_deadline(), None);
    assert_eq!(scheduler.delay_until_next(ms(100)), None);
    assert!(scheduler.drain_due(ms(100)).is_empty());
}

#[test]
fn earliest_deadline_fires_first_with_fifo_tie_breaking() {
    let mut scheduler = MainThreadScheduler::new();
    let scope = scheduler.alloc_scope();

    scheduler.schedule_after(scope, ms(10), ms(30), "t40-first");
    scheduler.schedule_after(scope, ms(10), ms(10), "t20-first");
    scheduler.schedule_after(scope, ms(10), ms(10), "t20-second");
    scheduler.schedule_after(scope, ms(10), ms(0), "t10-first");
    scheduler.schedule_after(scope, ms(10), ms(0), "t10-second");
    scheduler.schedule_after(scope, ms(10), ms(30), "t40-second");

    assert_eq!(scheduler.next_deadline(), Some(ms(10)));
    assert_eq!(scheduler.drain_due(ms(10)), vec!["t10-first", "t10-second"]);

    assert_eq!(scheduler.next_deadline(), Some(ms(20)));
    assert_eq!(scheduler.delay_until_next(ms(15)), Some(ms(5)));
    assert!(scheduler.drain_due(ms(19)).is_empty());
    assert_eq!(scheduler.drain_due(ms(20)), vec!["t20-first", "t20-second"]);

    assert_eq!(scheduler.next_deadline(), Some(ms(40)));
    assert_eq!(scheduler.drain_due(ms(50)), vec!["t40-first", "t40-second"]);

    assert!(scheduler.is_empty());
    assert_eq!(scheduler.next_deadline(), None);
}

#[test]
fn individual_cancellation_drops_payload_immediately_and_is_idempotent() {
    struct DropCounter(Arc<AtomicUsize>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let drops = Arc::new(AtomicUsize::new(0));
    let mut scheduler = MainThreadScheduler::new();
    let scope = scheduler.alloc_scope();

    let t1 = scheduler.schedule_after(scope, ms(0), ms(10), (1, DropCounter(Arc::clone(&drops))));
    let t2 = scheduler.schedule_after(scope, ms(0), ms(20), (2, DropCounter(Arc::clone(&drops))));
    assert_eq!(scheduler.pending_count(), 2);
    assert!(scheduler.has_pending(t1));
    assert!(scheduler.has_pending(t2));
    assert_eq!(scheduler.next_deadline(), Some(ms(10)));

    assert!(scheduler.cancel(t1));
    assert_eq!(
        drops.load(Ordering::SeqCst),
        1,
        "cancelled payload must be dropped immediately"
    );
    assert!(!scheduler.has_pending(t1));
    assert!(!scheduler.cancel(t1), "second cancel must be a no-op");
    assert!(!scheduler.cancel(ScheduleToken::INERT));
    assert_eq!(scheduler.next_deadline(), Some(ms(20)));

    let fired: Vec<u32> = scheduler
        .drain_due(ms(25))
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(fired, vec![2]);
    assert!(scheduler.is_empty());
    assert_eq!(scheduler.next_deadline(), None);
    assert!(!scheduler.cancel(t2), "already-fired token cannot cancel");
}

// REG-T113-1
#[test]
fn scope_invalidation_fences_all_stale_callbacks_and_preserves_other_scopes() {
    struct DropCounter(Arc<AtomicUsize>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let settings_drops = Arc::new(AtomicUsize::new(0));
    let mut scheduler = MainThreadScheduler::new();
    let settings_scope = scheduler.alloc_scope();
    let other_scope = scheduler.alloc_scope();

    let gen0 = scheduler.scope_generation(settings_scope);
    assert_eq!(gen0, Generation::INITIAL);

    let stale_a = scheduler.schedule_after(
        settings_scope,
        ms(0),
        ms(5),
        ("stale-a", DropCounter(Arc::clone(&settings_drops))),
    );
    let stale_b = scheduler.schedule_keyed_after(
        settings_scope,
        ScheduleKey::new("settings.prebuild"),
        ms(0),
        ms(20),
        ("stale-b", DropCounter(Arc::clone(&settings_drops))),
    );
    let survivor = scheduler.schedule_after(
        other_scope,
        ms(0),
        ms(15),
        ("other-live", DropCounter(Arc::new(AtomicUsize::new(0)))),
    );
    assert_eq!(stale_a.generation(), gen0);
    assert_eq!(stale_b.generation(), gen0);
    assert_eq!(scheduler.pending_count_in_scope(settings_scope), 2);
    assert_eq!(scheduler.pending_count_in_scope(other_scope), 1);

    // Close / reopen invalidates settings_scope: stale tasks are dropped immediately,
    // generation advances, and other scopes stay intact.
    let gen1 = scheduler.invalidate_scope(settings_scope);
    assert_ne!(gen1, gen0);
    assert!(!scheduler.is_generation_current(settings_scope, gen0));
    assert!(scheduler.is_generation_current(settings_scope, gen1));
    assert_eq!(
        settings_drops.load(Ordering::SeqCst),
        2,
        "all stale closures in invalidated scope must drop immediately"
    );
    assert!(!scheduler.has_pending(stale_a));
    assert!(!scheduler.has_pending(stale_b));
    assert!(!scheduler.has_pending_key(settings_scope, ScheduleKey::new("settings.prebuild")));
    assert_eq!(scheduler.pending_count_in_scope(settings_scope), 0);
    assert!(scheduler.has_pending(survivor));
    assert_eq!(scheduler.next_deadline(), Some(ms(15)));

    // Schedule a fresh task under the reopened generation.
    let fresh = scheduler.schedule_after(
        settings_scope,
        ms(10),
        ms(10),
        ("fresh-open", DropCounter(Arc::new(AtomicUsize::new(0)))),
    );
    assert_eq!(fresh.generation(), gen1);
    assert!(!scheduler.cancel(stale_a));

    let fired: Vec<&'static str> = scheduler
        .drain_due(ms(30))
        .into_iter()
        .map(|(label, _)| label)
        .collect();
    assert_eq!(fired, vec!["other-live", "fresh-open"]);
    assert!(scheduler.is_empty());
    assert_eq!(scheduler.next_deadline(), None);
}

#[test]
fn keyed_scheduling_replaces_prior_task_and_drops_it_immediately() {
    let drops = Arc::new(AtomicUsize::new(0));
    struct DropFlag(Arc<AtomicUsize>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let mut scheduler = MainThreadScheduler::new();
    let scope = scheduler.alloc_scope();
    let key = ScheduleKey::new("settings.geometry_resize");

    let first = scheduler.schedule_keyed_after(
        scope,
        key,
        ms(0),
        ms(100),
        ("first", DropFlag(Arc::clone(&drops))),
    );
    assert!(scheduler.has_pending(first));
    assert!(scheduler.has_pending_key(scope, key));
    assert_eq!(scheduler.next_deadline(), Some(ms(100)));

    let second = scheduler.schedule_keyed_after(
        scope,
        key,
        ms(40),
        ms(100),
        ("second", DropFlag(Arc::clone(&drops))),
    );
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert!(!scheduler.has_pending(first));
    assert!(scheduler.has_pending(second));
    assert_eq!(scheduler.pending_count(), 1);
    assert_eq!(scheduler.next_deadline(), Some(ms(140)));

    assert!(scheduler.drain_due(ms(120)).is_empty());
    let fired: Vec<&'static str> = scheduler
        .drain_due(ms(140))
        .into_iter()
        .map(|(label, _)| label)
        .collect();
    assert_eq!(fired, vec!["second"]);
    assert!(!scheduler.has_pending_key(scope, key));
    assert!(scheduler.is_empty());
}

#[test]
fn reentrant_zero_delay_scheduling_waits_for_next_turn_and_mid_turn_cancel_prevents_fire() {
    type Task = Box<dyn FnOnce() + 'static>;
    let scheduler: Rc<RefCell<MainThreadScheduler<Task>>> =
        Rc::new(RefCell::new(MainThreadScheduler::new()));
    let scope = scheduler.borrow_mut().alloc_scope();
    let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));

    // Task B is scheduled at t=0 for t=10ms, and Task A is scheduled at t=0 for t=5ms so A
    // fires first and cancels B before B can run in the same turn at t=10ms.
    let log_b = Rc::clone(&log);
    let token_b = scheduler.borrow_mut().schedule_after(
        scope,
        ms(0),
        ms(10),
        Box::new(move || log_b.borrow_mut().push("B-should-not-run")),
    );

    // Task A runs first (earlier deadline) and:
    // 1. cancels Task B (same turn)
    // 2. schedules Task C with Duration::ZERO (next turn!)
    let sched_a = Rc::clone(&scheduler);
    let log_a = Rc::clone(&log);
    scheduler.borrow_mut().schedule_after(
        scope,
        ms(0),
        ms(5),
        Box::new(move || {
            log_a.borrow_mut().push("A-turn-1");
            assert!(sched_a.borrow_mut().cancel(token_b));

            let log_c = Rc::clone(&log_a);
            sched_a.borrow_mut().schedule_next_turn(
                scope,
                ms(10),
                Box::new(move || log_c.borrow_mut().push("C-turn-2")),
            );
        }),
    );

    // Pump turn 1 at t=10ms.
    let pump_turn = |now: Duration| {
        let watermark = scheduler.borrow().begin_turn();
        loop {
            let next = scheduler.borrow_mut().pop_next_due(now, watermark);
            let Some(task) = next else {
                break;
            };
            task();
        }
    };

    pump_turn(ms(10));
    assert_eq!(
        *log.borrow(),
        vec!["A-turn-1"],
        "Task B was cancelled mid-turn and re-entrant zero-delay Task C must wait for turn 2"
    );
    assert_eq!(
        scheduler.borrow_mut().next_deadline(),
        Some(ms(10)),
        "Task C must remain armed for the next turn"
    );

    // Pump turn 2 at t=10ms.
    pump_turn(ms(10));
    assert_eq!(*log.borrow(), vec!["A-turn-1", "C-turn-2"]);
    assert!(scheduler.borrow().is_empty());
    assert_eq!(scheduler.borrow_mut().next_deadline(), None);
}

#[test]
fn mid_turn_scope_invalidation_blocks_remaining_due_tasks_in_same_turn() {
    type Task = Box<dyn FnOnce() + 'static>;
    let scheduler: Rc<RefCell<MainThreadScheduler<Task>>> =
        Rc::new(RefCell::new(MainThreadScheduler::new()));
    let scope = scheduler.borrow_mut().alloc_scope();
    let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));

    let sched_close = Rc::clone(&scheduler);
    let log_close = Rc::clone(&log);
    scheduler.borrow_mut().schedule_next_turn(
        scope,
        ms(0),
        Box::new(move || {
            log_close.borrow_mut().push("close");
            sched_close.borrow_mut().invalidate_scope(scope);
        }),
    );

    let log_stale = Rc::clone(&log);
    scheduler.borrow_mut().schedule_next_turn(
        scope,
        ms(0),
        Box::new(move || {
            log_stale.borrow_mut().push("stale-step-after-close");
        }),
    );

    let watermark = scheduler.borrow().begin_turn();
    loop {
        let next = scheduler.borrow_mut().pop_next_due(ms(0), watermark);
        let Some(task) = next else {
            break;
        };
        task();
    }

    assert_eq!(*log.borrow(), vec!["close"]);
    assert!(scheduler.borrow().is_empty());
    assert_eq!(scheduler.borrow_mut().next_deadline(), None);
}

#[test]
fn cancelling_last_task_returns_scheduler_to_idle_with_no_deadline() {
    let mut scheduler = MainThreadScheduler::new();
    let scope = ScheduleScope::GLOBAL;
    let tokens: Vec<ScheduleToken> = (0..100)
        .map(|i| scheduler.schedule_after(scope, ms(0), ms(i + 1), i))
        .collect();
    assert_eq!(scheduler.pending_count(), 100);
    for token in tokens {
        assert!(scheduler.cancel(token));
    }
    assert!(scheduler.is_empty());
    assert_eq!(scheduler.pending_count(), 0);
    assert_eq!(scheduler.next_deadline(), None);
}

// REG-T113-1
#[test]
fn keyed_cancellation_drops_payload_and_recomputes_the_deadline() {
    struct DropCounter(Arc<AtomicUsize>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let drops = Arc::new(AtomicUsize::new(0));
    let mut scheduler = MainThreadScheduler::new();
    let scope = scheduler.alloc_scope();
    let key_a = ScheduleKey::new("settings.preview_finished");
    let key_b = ScheduleKey::new("settings.geometry_resize");

    let token_a = scheduler.schedule_keyed_after(
        scope,
        key_a,
        ms(0),
        ms(10),
        ("a", DropCounter(Arc::clone(&drops))),
    );
    let token_b = scheduler.schedule_keyed_after(
        scope,
        key_b,
        ms(0),
        ms(20),
        ("b", DropCounter(Arc::new(AtomicUsize::new(0)))),
    );
    let survivor = scheduler.schedule_after(
        scope,
        ms(0),
        ms(15),
        ("survivor", DropCounter(Arc::new(AtomicUsize::new(0)))),
    );
    assert_eq!(scheduler.next_deadline(), Some(ms(10)));

    assert!(scheduler.cancel_key(scope, key_a));
    assert_eq!(
        drops.load(Ordering::SeqCst),
        1,
        "key-cancelled payload must be dropped immediately"
    );
    assert!(!scheduler.has_pending(token_a));
    assert!(!scheduler.has_pending_key(scope, key_a));
    assert!(scheduler.has_pending(token_b));
    assert!(scheduler.has_pending(survivor));
    assert_eq!(scheduler.next_deadline(), Some(ms(15)));
    assert!(
        !scheduler.cancel_key(scope, key_a),
        "second key cancel must be a no-op"
    );

    let fired: Vec<&'static str> = scheduler
        .drain_due(ms(30))
        .into_iter()
        .map(|(label, _)| label)
        .collect();
    assert_eq!(fired, vec!["survivor", "b"]);
    assert!(scheduler.is_empty());
    assert_eq!(scheduler.next_deadline(), None);
}

/// Structural guard (#113): Settings must spawn zero OS threads and use zero
/// `performSelector:...afterDelay:` calls for deferred UI steps, in
/// `settings_window.rs` and every `settings_window/` submodule. The one genuine
/// off-main worker is the telemetry sampler in `telemetry.rs`, which stays
/// cleanly separated and must not gain a sleep-based step either.
// REG-T113-1
#[test]
fn settings_window_spawns_zero_os_threads_for_deferred_steps() {
    let root = workspace_root();
    let settings_rel = "crates/glance-macos/src/settings_window.rs";
    let settings = std::fs::read_to_string(root.join(settings_rel)).expect(settings_rel);
    for forbidden in ["thread::spawn", "thread::Builder", "afterDelay:"] {
        assert!(
            !settings.contains(forbidden),
            "{settings_rel} must not contain {forbidden:?} for deferred Settings steps (use glance_macos::scheduler)"
        );
    }
    // The sole thread::sleep in settings_window.rs is the QA stress driver's
    // completion wait (qa_stress_wait), a harness poll of a finished segment,
    // not a scheduled UI step. Any second sleep reintroduces sleep-scheduling.
    assert_eq!(
        settings.matches("thread::sleep").count(),
        1,
        "{settings_rel} must keep its only thread::sleep inside qa_stress_wait"
    );

    let submodule_dir = root.join("crates/glance-macos/src/settings_window");
    let mut submodule_files: Vec<PathBuf> = std::fs::read_dir(&submodule_dir)
        .expect("settings_window directory")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    submodule_files.sort();
    assert!(
        !submodule_files.is_empty(),
        "settings_window submodules must be discoverable"
    );
    for path in &submodule_files {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("submodule file name");
        let rel = format!("crates/glance-macos/src/settings_window/{name}");
        let source = std::fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        if name == "telemetry.rs" {
            // The genuine off-main sampling worker: since #116 it runs on the managed
            // `glance_core::worker` lifecycle (named thread, mailbox, bounded stop)
            // rather than a raw `thread::Builder`, and posts back through
            // schedule_main. It is the only Settings thread allowed to exist.
            assert!(
                source.contains("glance-telemetry") && source.contains("WorkerHandle"),
                "{rel} must keep the genuine off-main telemetry worker"
            );
        } else {
            for forbidden in ["thread::spawn", "thread::Builder"] {
                assert!(
                    !source.contains(forbidden),
                    "{rel} must not contain {forbidden:?} for deferred Settings steps (use glance_macos::scheduler)"
                );
            }
        }
        for forbidden in ["thread::sleep", "afterDelay:"] {
            assert!(
                !source.contains(forbidden),
                "{rel} must not contain {forbidden:?} for deferred Settings steps (use glance_macos::scheduler)"
            );
        }
    }

    // Verify Settings uses the main-thread scheduler and invalidates its scope on close/reopen.
    assert!(
        settings.contains("crate::scheduler") && settings.contains("invalidate_scope"),
        "settings_window.rs must route deferred work through crate::scheduler and fence on scope invalidation"
    );
}
