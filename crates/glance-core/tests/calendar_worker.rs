//! Store-change coalescing at the calendar worker seam (#84 review).
//!
//! `EKEventStoreChangedNotification` is delivered per change. The worker must coalesce a
//! burst into one reconcile/fetch and then re-arm for the next burst: a one-shot latch would
//! drop every notification after the first one and leave the loaded week stale forever.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use glance_core::calendar::{CalendarAuthStatus, CalendarWeekRequest};
use glance_core::calendar_worker::{
    CalendarBackend, CalendarService, CalendarWorker, CalendarWorkerMessage, EventSink,
    PublishedAuth, StatusProbe, run_calendar_worker,
};
use glance_core::platform::PlatformEvent;

struct CountingBackend {
    fetches: Arc<AtomicUsize>,
}

impl CalendarBackend for CountingBackend {
    type Store = ();

    fn authorization_status(&self) -> CalendarAuthStatus {
        CalendarAuthStatus::Authorized
    }

    fn create_store(&mut self) {}

    fn request_events_access(&mut self, _store: &()) {}

    fn request_reminders_access(&mut self, _store: &()) {}

    fn fetch_week(&mut self, _store: &(), _week: CalendarWeekRequest) {
        self.fetches.fetch_add(1, Ordering::SeqCst);
    }

    fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
        true
    }
}

fn wait_for_fetches(fetches: &AtomicUsize, expected: usize) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        if fetches.load(Ordering::SeqCst) >= expected {
            return true;
        }
        thread::sleep(Duration::from_millis(2));
    }
    false
}

// REG-142: see docs/regressions.md
#[test]
fn two_store_change_bursts_each_refetch_the_authorized_week() {
    let (tx, rx) = mpsc::channel::<CalendarWorkerMessage>();
    let fetches = Arc::new(AtomicUsize::new(0));
    let backend = CountingBackend {
        fetches: Arc::clone(&fetches),
    };
    let sink: glance_core::calendar_worker::EventSink = Arc::new(|_event: PlatformEvent| {});
    let worker = CalendarWorker::new(
        backend,
        PublishedAuth::new(),
        sink,
        Arc::new(Mutex::new(CalendarWeekRequest::Today)),
    );
    let handle = thread::Builder::new()
        .name("calendar-worker-test".into())
        .spawn(move || run_calendar_worker(rx, worker))
        .expect("worker thread");

    // A burst of notifications is one reconcile/fetch.
    tx.send(CalendarWorkerMessage::StoreChanged).expect("first");
    tx.send(CalendarWorkerMessage::StoreChanged).expect("dup");
    assert!(
        wait_for_fetches(&fetches, 1),
        "the coalesced burst must fetch the week once"
    );

    // A later notification must fetch again (the first store change is not a one-shot).
    tx.send(CalendarWorkerMessage::StoreChanged)
        .expect("second");
    assert!(
        wait_for_fetches(&fetches, 2),
        "a later store change must refetch, not stay latched after the first"
    );

    tx.send(CalendarWorkerMessage::Shutdown).expect("shutdown");
    handle.join().expect("worker exits");
}

/// A backend whose EventKit fetch blocks like a slow XPC round-trip.
struct SlowBackend {
    started: Arc<AtomicBool>,
    delay: Duration,
}

impl CalendarBackend for SlowBackend {
    type Store = ();

    fn authorization_status(&self) -> CalendarAuthStatus {
        CalendarAuthStatus::Authorized
    }

    fn create_store(&mut self) {}

    fn request_events_access(&mut self, _store: &()) {}

    fn request_reminders_access(&mut self, _store: &()) {}

    fn fetch_week(&mut self, _store: &(), _week: CalendarWeekRequest) {
        self.started.store(true, Ordering::SeqCst);
        thread::sleep(self.delay);
    }

    fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
        true
    }
}

// REG-149: see docs/regressions.md
#[test]
fn shutdown_never_blocks_the_caller_on_an_in_flight_eventkit_fetch() {
    let started = Arc::new(AtomicBool::new(false));
    let started_backend = Arc::clone(&started);
    let sink: EventSink = Arc::new(|_event: PlatformEvent| {});
    let probe: StatusProbe = Arc::new(|| CalendarAuthStatus::Authorized);
    let mut service = CalendarService::new(sink, probe, true, move |_tx| SlowBackend {
        started: started_backend,
        delay: Duration::from_millis(400),
    });
    service.init();
    service.refresh(CalendarWeekRequest::Today);
    let wait = Instant::now();
    while !started.load(Ordering::SeqCst) && wait.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        started.load(Ordering::SeqCst),
        "the slow fetch must be in flight before shutdown"
    );

    let shutdown_started = Instant::now();
    service.shutdown();
    let elapsed = shutdown_started.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "quit must not join a blocked EventKit worker (waited {elapsed:?})"
    );
}
