//! Deterministic Calendar authorization worker coverage without EventKit or TCC.
//!
//! The real adapter injects an `EventKitBackend`; these tests inject a fake auth provider
//! and store factory so grants, store recreation, refresh and publication are covered
//! without TCC or a real `EKEventStore`.

#![cfg(target_os = "macos")]

use std::sync::{Arc, Mutex};

use glance_core::calendar::CalendarAuthStatus;
use glance_core::platform::PlatformEvent;
use glance_macos::calendar_auth::{
    CalendarBackend, CalendarWorker, CalendarWorkerMessage, GrantKind, PublishedAuth,
};

#[derive(Debug)]
struct FakeStore {
    generation: u64,
}

struct FakeBackend {
    status: CalendarAuthStatus,
    next_generation: u64,
    created_generations: Vec<u64>,
    fetched: Vec<(u64, i32)>,
    events_requests: usize,
    reminders_requests: usize,
    saved_reminders: Vec<(String, bool)>,
}

impl FakeBackend {
    fn new(status: CalendarAuthStatus) -> Self {
        Self {
            status,
            next_generation: 1,
            created_generations: Vec::new(),
            fetched: Vec::new(),
            events_requests: 0,
            reminders_requests: 0,
            saved_reminders: Vec::new(),
        }
    }

    fn grant(&mut self, status: CalendarAuthStatus) {
        self.status = status;
    }
}

impl CalendarBackend for FakeBackend {
    type Store = FakeStore;

    fn authorization_status(&self) -> CalendarAuthStatus {
        self.status
    }

    fn create_store(&mut self) -> Self::Store {
        let generation = self.next_generation;
        self.next_generation += 1;
        self.created_generations.push(generation);
        FakeStore { generation }
    }

    fn request_events_access(&mut self, _store: &Self::Store) {
        // Deliberately returns immediately: the completion arrives as a separate message.
        self.events_requests += 1;
    }

    fn request_reminders_access(&mut self, _store: &Self::Store) {
        self.reminders_requests += 1;
    }

    fn fetch_week(&mut self, store: &Self::Store, week_offset_weeks: i32) {
        self.fetched.push((store.generation, week_offset_weeks));
    }

    fn set_reminder_completed(&mut self, _store: &Self::Store, id: &str, completed: bool) -> bool {
        self.saved_reminders.push((id.to_owned(), completed));
        true
    }
}

fn make_worker(
    status: CalendarAuthStatus,
) -> (CalendarWorker<FakeBackend>, Arc<Mutex<Vec<PlatformEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink: Arc<dyn Fn(PlatformEvent) + Send + Sync> = Arc::new(move |event| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(event);
        }
    });
    let worker = CalendarWorker::new(FakeBackend::new(status), PublishedAuth::new(), sink);
    (worker, events)
}

fn published_statuses(events: &Arc<Mutex<Vec<PlatformEvent>>>) -> Vec<CalendarAuthStatus> {
    events
        .lock()
        .expect("events lock")
        .iter()
        .filter_map(|event| match event {
            PlatformEvent::CalendarAuthChanged(status) => Some(*status),
            _ => None,
        })
        .collect()
}

#[test]
fn events_and_reminders_are_requested_independently_without_blocking() {
    let (mut worker, events) = make_worker(CalendarAuthStatus::NotDetermined);

    worker.handle(CalendarWorkerMessage::RequestAccess);

    assert_eq!(worker.backend().events_requests, 1);
    assert_eq!(
        worker.backend().reminders_requests,
        0,
        "reminders wait for the events completion"
    );
    assert_eq!(
        worker.backend().created_generations,
        vec![1],
        "one store is created to display both prompts"
    );
    assert_eq!(
        published_statuses(&events),
        vec![CalendarAuthStatus::NotDetermined]
    );

    // Clicking Allow Access again while a prompt is up must not double-prompt.
    worker.handle(CalendarWorkerMessage::RequestAccess);
    assert_eq!(worker.backend().events_requests, 1);
    assert_eq!(worker.backend().reminders_requests, 0);

    // The events completion (still undecided) asks for reminders, once.
    worker.handle(CalendarWorkerMessage::GrantCompleted {
        kind: GrantKind::Events,
        granted: false,
    });
    assert_eq!(worker.backend().reminders_requests, 1);
    worker.handle(CalendarWorkerMessage::RequestAccess);
    assert_eq!(worker.backend().reminders_requests, 1);
}

#[test]
fn each_independent_grant_publishes_and_the_first_fetch_uses_a_fresh_store() {
    for kind in [GrantKind::Events, GrantKind::Reminders] {
        let (mut worker, events) = make_worker(CalendarAuthStatus::NotDetermined);
        worker.handle(CalendarWorkerMessage::RequestAccess);
        assert_eq!(worker.backend().created_generations, vec![1]);

        // The grant commits: the completion callback reports it and TCC now reads Authorized.
        worker.backend_mut().grant(CalendarAuthStatus::Authorized);
        worker.handle(CalendarWorkerMessage::GrantCompleted {
            kind,
            granted: true,
        });

        assert_eq!(
            published_statuses(&events),
            vec![
                CalendarAuthStatus::NotDetermined,
                CalendarAuthStatus::Authorized
            ],
            "{kind:?} grant must publish the new authorization"
        );
        assert_eq!(
            worker.backend().created_generations,
            vec![1, 2],
            "{kind:?} grant must replace the pre-grant store"
        );
        assert_eq!(
            worker.backend().fetched,
            vec![(2, 0)],
            "{kind:?}: the first post-grant fetch must use the fresh store, not the prompt store"
        );

        // The other prompt's completion must not re-publish an unchanged status.
        let other = match kind {
            GrantKind::Events => GrantKind::Reminders,
            GrantKind::Reminders => GrantKind::Events,
        };
        worker.handle(CalendarWorkerMessage::GrantCompleted {
            kind: other,
            granted: true,
        });
        assert_eq!(
            published_statuses(&events).len(),
            2,
            "an unchanged status is never published twice"
        );
    }
}

#[test]
fn a_refresh_never_downgrades_a_granted_state() {
    let (mut worker, events) = make_worker(CalendarAuthStatus::Authorized);
    worker.handle(CalendarWorkerMessage::Init);
    assert_eq!(
        published_statuses(&events),
        vec![CalendarAuthStatus::Authorized]
    );

    // A stale passive read arrives while TCC is settling.
    worker
        .backend_mut()
        .grant(CalendarAuthStatus::NotDetermined);
    worker.handle(CalendarWorkerMessage::Refresh {
        week_offset_weeks: 0,
    });
    assert_eq!(
        published_statuses(&events),
        vec![CalendarAuthStatus::Authorized],
        "refresh must never publish a downgrade"
    );

    // The real status returns; a refresh then fetches without re-publishing.
    worker.backend_mut().grant(CalendarAuthStatus::Authorized);
    worker.handle(CalendarWorkerMessage::Refresh {
        week_offset_weeks: -1,
    });
    assert_eq!(
        published_statuses(&events).len(),
        1,
        "an unchanged authorization is silent"
    );
    assert_eq!(
        worker.backend().fetched,
        vec![(1, 0), (1, -1)],
        "the init week and the requested week both use the live store"
    );
}

#[test]
fn store_change_while_not_determined_publishes_the_grant_and_recreates_the_store() {
    let (mut worker, events) = make_worker(CalendarAuthStatus::NotDetermined);
    worker.handle(CalendarWorkerMessage::Init);
    worker.handle(CalendarWorkerMessage::RequestAccess);
    assert_eq!(worker.backend().created_generations, vec![1]);

    // The user grants access in System Settings; EventKit emits a store change.
    worker.backend_mut().grant(CalendarAuthStatus::Authorized);
    worker.handle(CalendarWorkerMessage::StoreChanged);

    assert_eq!(
        published_statuses(&events),
        vec![
            CalendarAuthStatus::NotDetermined,
            CalendarAuthStatus::Authorized
        ]
    );
    assert_eq!(
        worker.backend().created_generations,
        vec![1, 2],
        "the store used before the grant must be reset"
    );
    assert_eq!(
        worker.backend().fetched,
        vec![(2, 0)],
        "the store change loads the week with the fresh store"
    );
}

#[test]
fn recheck_publishes_only_on_a_real_change_and_is_lightweight_otherwise() {
    let (mut worker, events) = make_worker(CalendarAuthStatus::NotDetermined);
    worker.handle(CalendarWorkerMessage::Recheck);
    worker.handle(CalendarWorkerMessage::Recheck);

    assert_eq!(
        published_statuses(&events),
        vec![CalendarAuthStatus::NotDetermined],
        "recheck must not publish the same status repeatedly"
    );
    assert!(
        worker.backend().created_generations.is_empty(),
        "a recheck while unauthorized must not create an EventKit store"
    );
    assert!(worker.backend().fetched.is_empty());

    worker.backend_mut().grant(CalendarAuthStatus::Authorized);
    worker.handle(CalendarWorkerMessage::Recheck);
    assert_eq!(
        published_statuses(&events),
        vec![
            CalendarAuthStatus::NotDetermined,
            CalendarAuthStatus::Authorized
        ]
    );
    assert_eq!(worker.backend().created_generations, vec![1]);
    assert_eq!(worker.backend().fetched, vec![(1, 0)]);
}

#[test]
fn reminder_saves_need_a_store_and_shutdown_drops_it() {
    let (mut worker, _events) = make_worker(CalendarAuthStatus::NotDetermined);
    assert!(
        !worker.set_reminder_completed("rem-1", true),
        "no store means the save fails cleanly"
    );

    worker.handle(CalendarWorkerMessage::RequestAccess);
    assert!(worker.set_reminder_completed("rem-1", true));
    assert_eq!(
        worker.backend().saved_reminders,
        vec![("rem-1".to_owned(), true)]
    );

    assert!(!worker.handle(CalendarWorkerMessage::Shutdown));
    assert!(worker.store().is_none(), "shutdown releases the store");
}
