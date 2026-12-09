//! Interface tests for `glance_core::worker`: named thread lifecycle, cooperative
//! cancellation, bounded shutdown (grace then detach), panic containment, idempotent
//! teardown, and a `MediaMonitor`-style fake hanging media probe proving quit never blocks.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use glance_core::diag::{self, Config as DiagConfig};
use glance_core::worker::{RecvOutcome, ShutdownOutcome, WorkerConfig, WorkerHandle, WorkerSender};

fn init_diag_log() -> &'static PathBuf {
    static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
    LOG_PATH.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("glance-core-worker-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let path = dir.join("Glance.log");
        assert!(
            diag::start(DiagConfig::new(&path)),
            "worker test binary owns the process diagnostic log"
        );
        path
    })
}

/// Gate that simulates a genuinely uninterruptible foreign call (such as a hung
/// `NSAppleScript` or XPC call) for up to `max_wait`, while letting tests release the
/// detached thread cleanly before the test binary exits.
struct BlockingCallGate {
    released: Mutex<bool>,
    wake: Condvar,
}

impl BlockingCallGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            released: Mutex::new(false),
            wake: Condvar::new(),
        })
    }

    fn block_for(&self, max_wait: Duration) {
        let deadline = Instant::now() + max_wait;
        let mut guard = self.released.lock().unwrap_or_else(PoisonError::into_inner);
        while !*guard {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return;
            };
            let (next_guard, result) = self
                .wake
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
            if result.timed_out() {
                return;
            }
        }
    }

    fn release(&self) {
        let mut guard = self.released.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = true;
        drop(guard);
        self.wake.notify_all();
    }
}

fn wait_until(predicate: impl Fn() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !predicate() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

#[test]
fn cooperative_stop_names_thread_and_wakes_sleeping_worker_immediately() {
    let _log = init_diag_log();
    let observed_name = Arc::new(Mutex::new(None::<String>));
    let observed_name_worker = Arc::clone(&observed_name);
    let entered_wait = Arc::new(AtomicBool::new(false));
    let entered_wait_worker = Arc::clone(&entered_wait);
    let wake_saw_cancel = Arc::new(AtomicBool::new(false));
    let wake_saw_cancel_worker = Arc::clone(&wake_saw_cancel);

    let config = WorkerConfig::new("test-worker-coop");
    let mut handle = WorkerHandle::spawn(config, move |token| {
        let current = std::thread::current().name().map(str::to_owned);
        *observed_name_worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = current;
        entered_wait_worker.store(true, Ordering::Release);
        let cancelled = token.wait_timeout(Duration::from_secs(30));
        wake_saw_cancel_worker.store(cancelled, Ordering::Release);
    })
    .expect("spawn worker");

    assert_eq!(handle.name(), "test-worker-coop");
    assert!(
        wait_until(
            || entered_wait.load(Ordering::Acquire),
            Duration::from_secs(2)
        ),
        "worker never reached wait_timeout"
    );

    let stop_started = Instant::now();
    let outcome = handle.stop(Duration::from_secs(2));
    let elapsed = stop_started.elapsed();

    assert_eq!(outcome, ShutdownOutcome::Joined);
    assert!(
        elapsed < Duration::from_millis(250),
        "cooperative stop must wake wait_timeout immediately (took {elapsed:?})"
    );
    assert!(
        wake_saw_cancel.load(Ordering::Acquire),
        "wait_timeout must report cancellation when woken by stop"
    );
    assert_eq!(
        observed_name
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref(),
        Some("test-worker-coop")
    );
    assert!(handle.is_finished());
}

#[test]
fn wait_timeout_returns_false_when_duration_elapses_without_cancellation() {
    let _log = init_diag_log();
    let timed_out_cleanly = Arc::new(AtomicBool::new(false));
    let timed_out_worker = Arc::clone(&timed_out_cleanly);

    let mut handle = WorkerHandle::spawn(WorkerConfig::new("test-worker-timeout"), move |token| {
        let cancelled = token.wait_timeout(Duration::from_millis(10));
        timed_out_worker.store(!cancelled && !token.is_cancelled(), Ordering::Release);
    })
    .expect("spawn worker");

    assert!(
        wait_until(|| handle.is_finished(), Duration::from_secs(2)),
        "worker should finish after short wait_timeout"
    );
    assert!(timed_out_cleanly.load(Ordering::Acquire));
    assert_eq!(
        handle.stop(Duration::from_millis(200)),
        ShutdownOutcome::Joined
    );
}

#[test]
fn bounded_shutdown_detaches_hung_worker_within_grace_and_logs_diag_event() {
    let log_path = init_diag_log();
    let in_blocking_call = Arc::new(AtomicBool::new(false));
    let in_blocking_worker = Arc::clone(&in_blocking_call);
    let gate = BlockingCallGate::new();
    let gate_worker = Arc::clone(&gate);

    let mut handle = WorkerHandle::spawn(WorkerConfig::new("test-worker-hang"), move |_token| {
        in_blocking_worker.store(true, Ordering::Release);
        gate_worker.block_for(Duration::from_secs(10));
    })
    .expect("spawn hung worker");

    assert!(
        wait_until(
            || in_blocking_call.load(Ordering::Acquire),
            Duration::from_secs(2)
        ),
        "worker never entered simulated blocking call"
    );

    let grace = Duration::from_millis(50);
    let stop_started = Instant::now();
    let outcome = handle.stop(grace);
    let elapsed = stop_started.elapsed();

    // Release the detached thread after verifying bounded shutdown so the test binary exits cleanly.
    gate.release();

    assert_eq!(outcome, ShutdownOutcome::DetachedAfterGrace);
    assert!(
        elapsed < Duration::from_millis(250),
        "bounded shutdown exceeded grace budget: {elapsed:?}"
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diagnostic log");
    assert!(
        log.lines().any(|line| line.contains("lvl=warn")
            && line.contains("code=worker.detach")
            && line.contains("name=test-worker-hang")
            && line.contains("grace_ms=50")),
        "expected worker.detach diagnostic event in log:\n{log}"
    );
}

#[test]
fn panic_containment_logs_worker_panic_without_unwinding_and_hides_payload() {
    let log_path = init_diag_log();

    let mut handle_str =
        WorkerHandle::spawn(WorkerConfig::new("test-worker-panic-str"), |_token| {
            panic!("private track title panic payload");
        })
        .expect("spawn panicking worker (&str)");

    assert!(
        wait_until(|| handle_str.is_finished(), Duration::from_secs(2)),
        "panicking worker must mark completion promptly"
    );
    let stop_started = Instant::now();
    assert_eq!(
        handle_str.stop(Duration::from_millis(200)),
        ShutdownOutcome::Panicked
    );
    assert!(
        stop_started.elapsed() < Duration::from_millis(100),
        "stopping a panicked worker must return immediately"
    );

    let mut handle_non_str =
        WorkerHandle::spawn(WorkerConfig::new("test-worker-panic-int"), |_token| {
            std::panic::panic_any(42_u32);
        })
        .expect("spawn panicking worker (non-string)");

    assert!(
        wait_until(|| handle_non_str.is_finished(), Duration::from_secs(2)),
        "non-string panicking worker must mark completion promptly"
    );
    assert_eq!(
        handle_non_str.stop(Duration::from_millis(200)),
        ShutdownOutcome::Panicked
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diagnostic log");
    assert!(
        !log.contains("private track title panic payload"),
        "panic payload must be hashed as a private field:\n{log}"
    );
    assert!(
        log.lines().any(|line| line.contains("lvl=error")
            && line.contains("code=worker.panic")
            && line.contains("name=test-worker-panic-str")
            && line.contains("during_shutdown=false")
            && line.contains("message=h:")),
        "expected worker.panic event for string panic:\n{log}"
    );
    assert!(
        log.lines().any(|line| line.contains("lvl=error")
            && line.contains("code=worker.panic")
            && line.contains("name=test-worker-panic-int")
            && line.contains("message=h:")),
        "expected worker.panic event for non-string panic:\n{log}"
    );
}

#[test]
fn stop_is_idempotent_and_drop_enforces_configured_grace() {
    let log_path = init_diag_log();

    let mut handle = WorkerHandle::spawn(WorkerConfig::new("test-worker-idem"), |token| {
        token.wait();
    })
    .expect("spawn worker");

    assert_eq!(
        handle.stop(Duration::from_millis(200)),
        ShutdownOutcome::Joined
    );
    assert_eq!(
        handle.stop(Duration::from_millis(200)),
        ShutdownOutcome::AlreadyStopped
    );
    assert_eq!(
        handle.stop_with_default_grace(),
        ShutdownOutcome::AlreadyStopped
    );
    drop(handle);

    // Dropping a hung worker without calling stop() must also stay bounded by configured grace.
    let started = Arc::new(AtomicBool::new(false));
    let started_worker = Arc::clone(&started);
    let gate = BlockingCallGate::new();
    let gate_worker = Arc::clone(&gate);

    let config =
        WorkerConfig::new("test-worker-drop-grace").with_shutdown_grace(Duration::from_millis(40));
    let handle = WorkerHandle::spawn(config, move |_token| {
        started_worker.store(true, Ordering::Release);
        gate_worker.block_for(Duration::from_secs(10));
    })
    .expect("spawn hung worker for drop");

    assert!(
        wait_until(|| started.load(Ordering::Acquire), Duration::from_secs(2)),
        "worker never started"
    );

    let drop_started = Instant::now();
    drop(handle);
    let elapsed = drop_started.elapsed();
    gate.release();

    assert!(
        elapsed < Duration::from_millis(250),
        "Drop must respect configured shutdown_grace (took {elapsed:?})"
    );
    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diagnostic log");
    assert!(
        log.lines().any(|line| line.contains("code=worker.detach")
            && line.contains("name=test-worker-drop-grace")
            && line.contains("grace_ms=40")),
        "expected Drop to emit worker.detach:\n{log}"
    );
}

#[test]
fn mailbox_wakes_immediately_on_stop_even_with_live_cloned_sender() {
    let _log = init_diag_log();
    let processed = Arc::new(AtomicUsize::new(0));
    let processed_worker = Arc::clone(&processed);
    let timed_out_once = Arc::new(AtomicBool::new(false));
    let timed_out_worker = Arc::clone(&timed_out_once);

    let (tx, mut handle) = WorkerHandle::spawn_with_mailbox(
        WorkerConfig::new("test-worker-mailbox"),
        move |rx, _token| {
            assert_eq!(rx.try_recv(), None);
            if matches!(
                rx.recv_timeout(Duration::from_millis(10)),
                RecvOutcome::Timeout
            ) {
                timed_out_worker.store(true, Ordering::Release);
            }
            while let Some(value) = rx.recv() {
                processed_worker.fetch_add(value, Ordering::SeqCst);
            }
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)), RecvOutcome::Closed);
        },
    )
    .expect("spawn mailbox worker");

    let cloned_tx: WorkerSender<usize> = tx.clone();
    assert!(
        wait_until(
            || timed_out_once.load(Ordering::Acquire),
            Duration::from_secs(2)
        ),
        "recv_timeout should report Timeout when queue is empty"
    );

    assert!(tx.send(3));
    assert!(cloned_tx.send(4));
    assert!(
        wait_until(
            || processed.load(Ordering::SeqCst) == 7,
            Duration::from_secs(2)
        ),
        "mailbox worker should process queued messages"
    );

    // Keep both senders alive; stop() must still close the mailbox and wake recv() immediately.
    let stop_started = Instant::now();
    let outcome = handle.stop(Duration::from_millis(500));
    let elapsed = stop_started.elapsed();

    assert_eq!(outcome, ShutdownOutcome::Joined);
    assert!(
        elapsed < Duration::from_millis(200),
        "mailbox stop must wake blocked recv() immediately (took {elapsed:?})"
    );
    assert!(
        !cloned_tx.send(99),
        "sending to a stopped mailbox worker must return false"
    );
}

/// Models `MediaMonitor`'s worker loop (`glance-media`): lazy mailbox worker running
/// transport settle waits and blocking AppleScript/media probes, proving both cooperative
/// wake during settle delay and bounded quit within grace when a media call hangs.
#[test]
fn media_monitor_style_quit_completes_within_grace_while_fake_media_probe_hangs() {
    let log_path = init_diag_log();

    enum FakeMediaMsg {
        SendCommand,
        RefreshProbe,
    }

    struct FakeMediaMonitor {
        tx: Option<WorkerSender<FakeMediaMsg>>,
        worker: Option<WorkerHandle>,
        grace: Duration,
    }

    impl FakeMediaMonitor {
        fn quit(&mut self) -> ShutdownOutcome {
            self.tx = None;
            match self.worker.take() {
                Some(mut worker) => worker.stop(self.grace),
                None => ShutdownOutcome::AlreadyStopped,
            }
        }
    }

    // 1) Settle-delay wake: a transport command waiting in `token.wait_timeout(...)` wakes
    // immediately on quit without running the follow-up refresh.
    let in_settle = Arc::new(AtomicBool::new(false));
    let in_settle_worker = Arc::clone(&in_settle);
    let post_settle_refreshes = Arc::new(AtomicUsize::new(0));
    let post_settle_worker = Arc::clone(&post_settle_refreshes);

    let (tx, worker) = WorkerHandle::spawn_with_mailbox(
        WorkerConfig::new("test-media-settle").with_shutdown_grace(Duration::from_millis(50)),
        move |rx, token| {
            while let Some(msg) = rx.recv() {
                if token.is_cancelled() {
                    break;
                }
                if let FakeMediaMsg::SendCommand = msg {
                    in_settle_worker.store(true, Ordering::Release);
                    if token.wait_timeout(Duration::from_secs(5)) {
                        break;
                    }
                    post_settle_worker.fetch_add(1, Ordering::SeqCst);
                }
            }
        },
    )
    .expect("spawn fake media settle worker");

    assert!(tx.send(FakeMediaMsg::SendCommand));
    assert!(
        wait_until(|| in_settle.load(Ordering::Acquire), Duration::from_secs(2)),
        "worker never reached post-command settle wait"
    );

    let mut settle_monitor = FakeMediaMonitor {
        tx: Some(tx),
        worker: Some(worker),
        grace: Duration::from_millis(50),
    };
    let quit_started = Instant::now();
    assert_eq!(settle_monitor.quit(), ShutdownOutcome::Joined);
    assert!(
        quit_started.elapsed() < Duration::from_millis(200),
        "quit during settle delay must wake immediately"
    );
    assert_eq!(
        post_settle_refreshes.load(Ordering::SeqCst),
        0,
        "cancelled settle delay must skip follow-up refresh"
    );

    // 2) Hung AppleScript / media probe: fake probe blocks for 10s ignoring cancellation;
    // quit must detach within the 50ms grace and never deliver stale updates after shutdown.
    let probe_in_flight = Arc::new(AtomicBool::new(false));
    let probe_in_flight_worker = Arc::clone(&probe_in_flight);
    let stale_deliveries = Arc::new(AtomicUsize::new(0));
    let stale_deliveries_worker = Arc::clone(&stale_deliveries);
    let probe_gate = BlockingCallGate::new();
    let probe_gate_worker = Arc::clone(&probe_gate);

    let grace = Duration::from_millis(50);
    let (tx, worker) = WorkerHandle::spawn_with_mailbox(
        WorkerConfig::new("test-media-hung-probe").with_shutdown_grace(grace),
        move |rx, token| {
            while let Some(msg) = rx.recv() {
                if token.is_cancelled() {
                    break;
                }
                if let FakeMediaMsg::RefreshProbe = msg {
                    probe_in_flight_worker.store(true, Ordering::Release);
                    probe_gate_worker.block_for(Duration::from_secs(10));
                    if token.is_cancelled() {
                        break;
                    }
                    stale_deliveries_worker.fetch_add(1, Ordering::SeqCst);
                }
            }
        },
    )
    .expect("spawn fake hung media monitor worker");

    let observer_tx = tx.clone();
    assert!(tx.send(FakeMediaMsg::RefreshProbe));
    assert!(
        wait_until(
            || probe_in_flight.load(Ordering::Acquire),
            Duration::from_secs(2)
        ),
        "fake media probe never started"
    );

    let mut hung_monitor = FakeMediaMonitor {
        tx: Some(tx),
        worker: Some(worker),
        grace,
    };

    let quit_started = Instant::now();
    let outcome = hung_monitor.quit();
    let quit_elapsed = quit_started.elapsed();

    assert_eq!(outcome, ShutdownOutcome::DetachedAfterGrace);
    assert!(
        quit_elapsed < Duration::from_millis(250),
        "quit hung on blocked media probe (took {quit_elapsed:?})"
    );
    assert!(
        !observer_tx.send(FakeMediaMsg::RefreshProbe),
        "late observer notifications after quit must be rejected"
    );

    // Unblock the detached fake probe and verify it respects `token.is_cancelled()` and never
    // delivers a stale playback update after quit.
    probe_gate.release();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(
        stale_deliveries.load(Ordering::SeqCst),
        0,
        "detached probe must not deliver stale updates after cancellation"
    );

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diagnostic log");
    assert!(
        log.lines().any(|line| line.contains("lvl=warn")
            && line.contains("code=worker.detach")
            && line.contains("name=test-media-hung-probe")
            && line.contains("grace_ms=50")),
        "expected worker.detach log line for hung media probe:\n{log}"
    );
}

// REG-T116-1: see docs/regressions.md
#[test]
fn calendar_and_store_workers_contain_panics_and_shut_down_within_bound() {
    use std::sync::atomic::AtomicBool as TestAtomicBool;

    use glance_core::calendar::{CalendarAuthStatus, CalendarWeekRequest};
    use glance_core::calendar_worker::{
        CalendarBackend, CalendarService, EventSink, StatusProbe, TrustedCalendarGrants,
    };
    use glance_core::platform::PlatformEvent;
    use glance_core::store::{AsyncStoreWriter, AsyncWriterConfig, Store};
    use serde::{Deserialize, Serialize, Serializer};

    let log_path = init_diag_log();

    struct PanickingCalendarBackend {
        started: Arc<TestAtomicBool>,
    }
    impl CalendarBackend for PanickingCalendarBackend {
        type Store = ();
        fn authorization_status(&self) -> CalendarAuthStatus {
            CalendarAuthStatus::Authorized
        }
        fn create_store(&mut self) {}
        fn request_events_access(&mut self, _store: &()) {}
        fn request_reminders_access(&mut self, _store: &()) {}
        fn fetch_week(
            &mut self,
            _store: &(),
            _week: CalendarWeekRequest,
            _trusted: TrustedCalendarGrants,
        ) {
            self.started.store(true, Ordering::SeqCst);
            panic!("private calendar title panic payload");
        }
        fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
            false
        }
    }

    let started = Arc::new(TestAtomicBool::new(false));
    let started_backend = Arc::clone(&started);
    let sink: EventSink = Arc::new(|_event: PlatformEvent| {});
    let probe: StatusProbe = Arc::new(|| CalendarAuthStatus::Authorized);
    let mut service =
        CalendarService::new(sink, probe, true, move |_tx| PanickingCalendarBackend {
            started: started_backend,
        });
    service.init();
    service.refresh(CalendarWeekRequest::Today);
    assert!(
        wait_until(|| started.load(Ordering::SeqCst), Duration::from_secs(2)),
        "calendar fetch never started"
    );
    let shutdown_started = Instant::now();
    service.shutdown();
    assert!(
        shutdown_started.elapsed() < Duration::from_millis(500),
        "calendar shutdown after a worker panic must stay bounded (took {:?})",
        shutdown_started.elapsed()
    );
    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diagnostic log");
    let calendar_saw_panic_event = log
        .lines()
        .any(|line| line.contains("code=worker.panic") && line.contains("name=glance-eventkit"));
    let calendar_payload_hashed = !log.contains("private calendar title panic payload");

    #[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
    struct PanickingDoc {
        count: u32,
    }
    impl Serialize for PanickingDoc {
        fn serialize<S: Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            panic!("private saver payload panic")
        }
    }

    let dir = std::env::temp_dir().join(format!("glance-core-store-panic-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create store temp dir");
    let store_path = dir.join("doc.json");
    let store = Store::<PanickingDoc>::json(&store_path, 1).with_name("worker_panic_store");
    let writer = AsyncStoreWriter::start_with_config(
        store,
        AsyncWriterConfig {
            debounce: Duration::ZERO,
            max_coalesce: Duration::ZERO,
            shutdown_timeout: Duration::from_secs(2),
        },
    )
    .expect("start store writer");
    writer.enqueue(PanickingDoc { count: 1 });

    let saw_panic_event = wait_until(
        || {
            let _ = diag::flush(Duration::from_millis(100));
            fs::read_to_string(log_path).is_ok_and(|text| {
                text.lines().any(|line| {
                    line.contains("code=worker.panic")
                        && line.contains("name=glance-store-worker_panic_store")
                })
            })
        },
        Duration::from_secs(3),
    );
    let shutdown_started = Instant::now();
    let drained = writer.shutdown(Duration::from_secs(2));
    let shutdown_elapsed = shutdown_started.elapsed();
    drop(writer);
    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(log_path).expect("read diagnostic log");
    assert!(
        calendar_saw_panic_event,
        "calendar worker panic must be contained and logged as worker.panic for glance-eventkit:\n{log}"
    );
    assert!(
        calendar_payload_hashed,
        "calendar panic payload must be hashed, not written plain:\n{log}"
    );
    assert!(
        saw_panic_event,
        "store writer panic must be contained and logged as worker.panic for glance-store-worker_panic_store"
    );
    assert!(
        shutdown_elapsed < Duration::from_millis(1000),
        "store shutdown after a writer panic must return promptly, not wait out the drain timeout (took {shutdown_elapsed:?}, drained={drained})"
    );
    assert!(
        !log.contains("private saver payload panic"),
        "store panic payload must be hashed, not written plain:\n{log}"
    );
    drop(fs::remove_dir_all(&dir));
}

// REG-T116-1: see docs/regressions.md
#[test]
fn migrated_mailbox_worker_styles_detach_within_grace_when_blocking_call_hangs() {
    let _log = init_diag_log();
    for name in [
        "test-shelf-style",
        "test-telemetry-style",
        "test-supervisor-style",
    ] {
        let in_blocking_call = Arc::new(AtomicBool::new(false));
        let in_blocking_worker = Arc::clone(&in_blocking_call);
        let gate = BlockingCallGate::new();
        let gate_worker = Arc::clone(&gate);
        let (tx, mut handle) =
            WorkerHandle::spawn_with_mailbox(WorkerConfig::new(name), move |rx, _token| {
                while let Some(_msg) = rx.recv() {
                    in_blocking_worker.store(true, Ordering::Release);
                    gate_worker.block_for(Duration::from_secs(10));
                }
            })
            .expect("spawn migrated-style worker");
        assert!(tx.send(()));
        assert!(
            wait_until(
                || in_blocking_call.load(Ordering::Acquire),
                Duration::from_secs(2)
            ),
            "{name} worker never entered its blocking call"
        );
        let stop_started = Instant::now();
        let outcome = handle.stop(Duration::from_millis(50));
        let elapsed = stop_started.elapsed();
        gate.release();
        assert_eq!(
            outcome,
            ShutdownOutcome::DetachedAfterGrace,
            "{name} must detach after grace, not join a hung call"
        );
        assert!(
            elapsed < Duration::from_millis(250),
            "{name} shutdown must stay within grace (took {elapsed:?})"
        );
        drop(tx);
    }
}
