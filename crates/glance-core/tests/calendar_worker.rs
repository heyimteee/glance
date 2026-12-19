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
    CalendarBackend, CalendarService, CalendarShared, CalendarWorker, CalendarWorkerMessage,
    EventSink, GrantKind, StatusProbe, TrustedCalendarGrants, run_calendar_worker,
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

    fn fetch_week(
        &mut self,
        _store: &(),
        _week: CalendarWeekRequest,
        _trusted: TrustedCalendarGrants,
    ) {
        self.fetches.fetch_add(1, Ordering::SeqCst);
    }

    fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
        true
    }
}

// REG-142: see docs/regressions.md
// REG-142 (core path superseded by #138): a store-change burst still coalesces to one event
// and re-arms for the next burst, but the worker now forwards the core store-changed event
// instead of fetching through a private path. The core refresh is covered by calendar_service.
#[test]
fn two_store_change_bursts_each_refetch_the_authorized_week() {
    let (tx, rx) = mpsc::channel::<CalendarWorkerMessage>();
    let fetches = Arc::new(AtomicUsize::new(0));
    let backend = CountingBackend {
        fetches: Arc::clone(&fetches),
    };
    let observed = Arc::new(AtomicUsize::new(0));
    let sink_observed = Arc::clone(&observed);
    let sink: glance_core::calendar_worker::EventSink = Arc::new(move |event: PlatformEvent| {
        if matches!(event, PlatformEvent::CalendarStoreChanged) {
            sink_observed.fetch_add(1, Ordering::SeqCst);
        }
    });
    let worker = CalendarWorker::new(backend, CalendarShared::new(), sink);
    let handle = thread::Builder::new()
        .name("calendar-worker-test".into())
        .spawn(move || run_calendar_worker(rx, worker))
        .expect("worker thread");

    // A burst of notifications is one core event and zero worker-private fetches.
    tx.send(CalendarWorkerMessage::StoreChanged).expect("first");
    tx.send(CalendarWorkerMessage::StoreChanged).expect("dup");
    let wait = Instant::now();
    while observed.load(Ordering::SeqCst) == 0 && wait.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        observed.load(Ordering::SeqCst),
        1,
        "the coalesced burst must forward one store-changed event"
    );
    assert_eq!(
        fetches.load(Ordering::SeqCst),
        0,
        "the worker must not fetch privately on a store change"
    );

    // A later notification must forward again (the first store change is not a one-shot).
    tx.send(CalendarWorkerMessage::StoreChanged)
        .expect("second");
    let wait = Instant::now();
    while observed.load(Ordering::SeqCst) < 2 && wait.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        observed.load(Ordering::SeqCst),
        2,
        "a later store change must forward again, not stay latched after the first"
    );
    assert_eq!(fetches.load(Ordering::SeqCst), 0);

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

    fn fetch_week(
        &mut self,
        _store: &(),
        _week: CalendarWeekRequest,
        _trusted: TrustedCalendarGrants,
    ) {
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

#[derive(Clone, Copy)]
struct ScriptedAuth {
    events: CalendarAuthStatus,
    reminders: CalendarAuthStatus,
}

impl ScriptedAuth {
    fn both(status: CalendarAuthStatus) -> Self {
        Self {
            events: status,
            reminders: status,
        }
    }

    fn combined(self) -> CalendarAuthStatus {
        if self.events == CalendarAuthStatus::Authorized
            || self.reminders == CalendarAuthStatus::Authorized
        {
            CalendarAuthStatus::Authorized
        } else if self.events == CalendarAuthStatus::NotDetermined
            || self.reminders == CalendarAuthStatus::NotDetermined
        {
            CalendarAuthStatus::NotDetermined
        } else if self.events == CalendarAuthStatus::Disabled
            && self.reminders == CalendarAuthStatus::Disabled
        {
            CalendarAuthStatus::Disabled
        } else {
            CalendarAuthStatus::Denied
        }
    }
}

struct RecordingTrustBackend {
    auth: ScriptedAuth,
    fetches: Vec<(CalendarWeekRequest, TrustedCalendarGrants)>,
}

impl RecordingTrustBackend {
    fn new(auth: ScriptedAuth) -> Self {
        Self {
            auth,
            fetches: Vec::new(),
        }
    }
}

impl CalendarBackend for RecordingTrustBackend {
    type Store = ();

    fn authorization_status(&self) -> CalendarAuthStatus {
        self.auth.combined()
    }

    fn entity_status(&self, kind: GrantKind) -> CalendarAuthStatus {
        match kind {
            GrantKind::Events => self.auth.events,
            GrantKind::Reminders => self.auth.reminders,
        }
    }

    fn create_store(&mut self) {}

    fn request_events_access(&mut self, _store: &()) {}

    fn request_reminders_access(&mut self, _store: &()) {}

    fn fetch_week(
        &mut self,
        _store: &(),
        week: CalendarWeekRequest,
        trusted: TrustedCalendarGrants,
    ) {
        self.fetches.push((week, trusted));
    }

    fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
        true
    }
}

fn recording_worker(
    auth: ScriptedAuth,
) -> (
    CalendarWorker<RecordingTrustBackend>,
    Arc<Mutex<Vec<PlatformEvent>>>,
    CalendarShared,
) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: EventSink = Arc::new(move |event: PlatformEvent| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let shared = CalendarShared::new();
    let worker = CalendarWorker::new(RecordingTrustBackend::new(auth), shared.clone(), sink);
    (worker, events, shared)
}

#[test]
fn grant_completed_forwards_per_entity_trusted_grants_while_tcc_caches_not_determined() {
    let (mut worker, events, shared) =
        recording_worker(ScriptedAuth::both(CalendarAuthStatus::NotDetermined));

    // Events prompt completes with granted=true while TCC still reports NotDetermined.
    worker.handle(CalendarWorkerMessage::GrantCompleted {
        kind: GrantKind::Events,
        granted: true,
    });
    assert_eq!(
        worker.trusted_grants(),
        TrustedCalendarGrants {
            events: true,
            reminders: false,
        }
    );
    assert_eq!(
        worker.backend().fetches,
        vec![(
            CalendarWeekRequest::Today,
            TrustedCalendarGrants {
                events: true,
                reminders: false,
            }
        )],
        "Events grant must pass trusted.events=true and trusted.reminders=false to fetch_week"
    );
    assert_eq!(
        *events.lock().expect("events"),
        vec![PlatformEvent::CalendarAuthChanged(
            CalendarAuthStatus::Authorized
        )]
    );

    // Subsequent passive refresh while TCC still caches NotDetermined preserves trusted.events.
    let generation = shared.request_week(CalendarWeekRequest::Offset(1));
    worker.handle(CalendarWorkerMessage::Refresh {
        week: CalendarWeekRequest::Offset(1),
        generation,
    });
    assert_eq!(
        worker.backend().fetches.last().copied(),
        Some((
            CalendarWeekRequest::Offset(1),
            TrustedCalendarGrants {
                events: true,
                reminders: false,
            }
        ))
    );

    // Sequential Reminders prompt completes with granted=true while TCC still caches NotDetermined.
    worker.handle(CalendarWorkerMessage::GrantCompleted {
        kind: GrantKind::Reminders,
        granted: true,
    });
    assert_eq!(
        worker.trusted_grants(),
        TrustedCalendarGrants {
            events: true,
            reminders: true,
        }
    );
    assert_eq!(
        worker.backend().fetches.last().copied(),
        Some((
            CalendarWeekRequest::Today,
            TrustedCalendarGrants {
                events: true,
                reminders: true,
            }
        )),
        "Reminders grant must also set trusted.reminders=true"
    );
}

#[test]
fn revocation_clears_trusted_grants_and_stops_fetching() {
    for revoked in [CalendarAuthStatus::Denied, CalendarAuthStatus::Disabled] {
        let (mut worker, events, shared) =
            recording_worker(ScriptedAuth::both(CalendarAuthStatus::NotDetermined));

        worker.handle(CalendarWorkerMessage::GrantCompleted {
            kind: GrantKind::Events,
            granted: true,
        });
        worker.handle(CalendarWorkerMessage::GrantCompleted {
            kind: GrantKind::Reminders,
            granted: true,
        });
        assert_eq!(
            worker.trusted_grants(),
            TrustedCalendarGrants {
                events: true,
                reminders: true,
            }
        );
        let fetches_before_revoke = worker.backend().fetches.len();
        assert!(fetches_before_revoke >= 2);

        // User revokes access (or feature is disabled).
        worker.backend_mut().auth = ScriptedAuth::both(revoked);
        let generation = shared.request_week(CalendarWeekRequest::Today);
        worker.handle(CalendarWorkerMessage::Refresh {
            week: CalendarWeekRequest::Today,
            generation,
        });

        assert_eq!(
            worker.trusted_grants(),
            TrustedCalendarGrants::default(),
            "revocation ({revoked:?}) must clear all trusted grants immediately"
        );
        assert_eq!(
            worker.backend().fetches.len(),
            fetches_before_revoke,
            "revocation ({revoked:?}) must stop fetching immediately"
        );
        if revoked == CalendarAuthStatus::Denied {
            assert_eq!(
                events.lock().expect("events").last(),
                Some(&PlatformEvent::CalendarAuthChanged(
                    CalendarAuthStatus::Denied
                )),
                "Denied revocation must publish CalendarAuthChanged(Denied)"
            );
        }

        // Even if TCC later reads NotDetermined again without a new grant, trusted state and
        // trusted_grants stay cleared so no stale fetch happens.
        worker.backend_mut().auth = ScriptedAuth::both(CalendarAuthStatus::NotDetermined);
        let generation = shared.request_week(CalendarWeekRequest::Today);
        worker.handle(CalendarWorkerMessage::Refresh {
            week: CalendarWeekRequest::Today,
            generation,
        });
        assert_eq!(
            worker.backend().fetches.len(),
            fetches_before_revoke,
            "post-revocation NotDetermined refresh must not fetch without a fresh grant"
        );
    }
}

#[test]
fn denying_reminders_after_events_grant_keeps_events_trusted_without_trusting_reminders() {
    let (mut worker, events, _shared) =
        recording_worker(ScriptedAuth::both(CalendarAuthStatus::NotDetermined));

    worker.handle(CalendarWorkerMessage::GrantCompleted {
        kind: GrantKind::Events,
        granted: true,
    });
    // Reminders prompt is denied while Events TCC status remains cached NotDetermined.
    worker.backend_mut().auth.reminders = CalendarAuthStatus::Denied;
    worker.handle(CalendarWorkerMessage::GrantCompleted {
        kind: GrantKind::Reminders,
        granted: false,
    });

    assert_eq!(
        worker.trusted_grants(),
        TrustedCalendarGrants {
            events: true,
            reminders: false,
        }
    );
    assert_eq!(
        worker.backend().fetches.last().copied(),
        Some((
            CalendarWeekRequest::Today,
            TrustedCalendarGrants {
                events: true,
                reminders: false,
            }
        ))
    );
    assert_eq!(
        *events.lock().expect("events"),
        vec![PlatformEvent::CalendarAuthChanged(
            CalendarAuthStatus::Authorized
        )],
        "denying Reminders must not downgrade an already-granted Events session"
    );
}

#[test]
fn revoking_single_trusted_entity_prunes_that_entity_grant() {
    let (mut worker, _events, shared) =
        recording_worker(ScriptedAuth::both(CalendarAuthStatus::NotDetermined));

    worker.handle(CalendarWorkerMessage::GrantCompleted {
        kind: GrantKind::Events,
        granted: true,
    });
    worker.handle(CalendarWorkerMessage::GrantCompleted {
        kind: GrantKind::Reminders,
        granted: true,
    });

    // Events is revoked while Reminders remains cached NotDetermined.
    worker.backend_mut().auth.events = CalendarAuthStatus::Denied;
    let generation = shared.request_week(CalendarWeekRequest::Today);
    worker.handle(CalendarWorkerMessage::Refresh {
        week: CalendarWeekRequest::Today,
        generation,
    });
    assert_eq!(
        worker.trusted_grants(),
        TrustedCalendarGrants {
            events: false,
            reminders: true,
        }
    );
    assert_eq!(
        worker.backend().fetches.last().copied(),
        Some((
            CalendarWeekRequest::Today,
            TrustedCalendarGrants {
                events: false,
                reminders: true,
            }
        ))
    );

    // Revoking Reminders as well clears everything and stops fetching.
    let fetches_before = worker.backend().fetches.len();
    worker.backend_mut().auth.reminders = CalendarAuthStatus::Denied;
    let generation = shared.request_week(CalendarWeekRequest::Today);
    worker.handle(CalendarWorkerMessage::Refresh {
        week: CalendarWeekRequest::Today,
        generation,
    });
    assert_eq!(worker.trusted_grants(), TrustedCalendarGrants::default());
    assert_eq!(worker.backend().fetches.len(), fetches_before);
}
