//! Red-first acceptance tests for #138: one `CalendarService` owner.
//!
//! These drive the real `CalendarService` and `NotchSession` over fake EventKit seams to
//! prove the Settings recheck storm, stale-generation responses and the worker-private
//! store-change bypass are gone.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekRequest, CalendarWeekSnapshot, DAYS_PER_WEEK, local_day_start_epoch_secs,
};
use glance_core::calendar_worker::{
    CalendarBackend, CalendarService, CalendarWorkerMessage, EventSink, FetchedWeek, StatusProbe,
    TrustedCalendarGrants,
};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};

const NOW: i64 = 1_800_000_000;
const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn current_week_start(now: i64) -> i64 {
    let day = local_day_start_epoch_secs(now, 0);
    let weekday_index = (day.div_euclid(DAY) + 3).rem_euclid(7); // Monday = 0
    day - weekday_index * DAY
}

fn week_bounds(week_start: i64) -> Vec<CalendarDayBounds> {
    (0..DAYS_PER_WEEK)
        .map(|index| CalendarDayBounds {
            start_epoch_secs: week_start + index as i64 * DAY,
            end_epoch_secs: week_start + (index as i64 + 1) * DAY,
            utc_offset_secs: 0,
            weekday_label: format!("D{index}"),
            date_label: format!("{}", index + 1),
        })
        .collect()
}

fn snapshot_for_request(week: CalendarWeekRequest, now: i64) -> CalendarWeekSnapshot {
    let current = current_week_start(now);
    let (week_start, offset) = match week {
        CalendarWeekRequest::Today => (current, 0),
        CalendarWeekRequest::Offset(offset) => (current + i64::from(offset) * 7 * DAY, offset),
        CalendarWeekRequest::WeekStart(start) => (start, ((start - current) / (7 * DAY)) as i32),
    };
    let item = CalendarItem {
        id: format!("ev-{week_start}"),
        calendar_id: "cal-work".into(),
        title: "Standup".into(),
        color: CalendarColor::DEFAULT_BLUE,
        start_epoch_secs: week_start + 10 * HOUR,
        end_epoch_secs: week_start + 10 * HOUR + 1_800,
        is_all_day: false,
        kind: CalendarItemKind::Event,
        utc_offset_secs: None,
    };
    CalendarWeekSnapshot::new(
        offset,
        local_day_start_epoch_secs(now, 0) + DAY,
        week_bounds(week_start),
        vec![item],
        now,
    )
}

struct HarnessBackend {
    auth: Arc<Mutex<CalendarAuthStatus>>,
    auth_reads: Arc<AtomicUsize>,
    stores_created: Arc<AtomicUsize>,
    fetches: Arc<Mutex<Vec<CalendarWeekRequest>>>,
    sink: EventSink,
}

impl CalendarBackend for HarnessBackend {
    type Store = ();

    fn authorization_status(&self) -> CalendarAuthStatus {
        self.auth_reads.fetch_add(1, Ordering::SeqCst);
        *self
            .auth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn entity_status(&self, _kind: glance_core::calendar_worker::GrantKind) -> CalendarAuthStatus {
        *self
            .auth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn create_store(&mut self) {
        self.stores_created.fetch_add(1, Ordering::SeqCst);
    }

    fn request_events_access(&mut self, _store: &()) {}

    fn request_reminders_access(&mut self, _store: &()) {}

    fn fetch_week(
        &mut self,
        _store: &(),
        week: CalendarWeekRequest,
        _trusted: TrustedCalendarGrants,
    ) {
        self.record_fetch(week);
        (self.sink)(PlatformEvent::CalendarUpdated {
            snapshot: snapshot_for_request(week, NOW),
            now_epoch_secs: NOW,
        });
    }

    fn fetch_week_result(
        &mut self,
        _store: &(),
        week: CalendarWeekRequest,
        _trusted: TrustedCalendarGrants,
    ) -> Option<FetchedWeek> {
        self.record_fetch(week);
        Some(FetchedWeek {
            snapshot: snapshot_for_request(week, NOW),
            now_epoch_secs: NOW,
        })
    }

    fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
        true
    }
}

impl HarnessBackend {
    fn record_fetch(&self, week: CalendarWeekRequest) {
        self.fetches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(week);
    }
}

struct ServiceHarness {
    session: Arc<Mutex<NotchSession<FakePlatform>>>,
    service: CalendarService<HarnessBackend>,
    auth: Arc<Mutex<CalendarAuthStatus>>,
    auth_reads: Arc<AtomicUsize>,
    stores_created: Arc<AtomicUsize>,
    fetches: Arc<Mutex<Vec<CalendarWeekRequest>>>,
    published: Arc<Mutex<Vec<CalendarAuthStatus>>>,
    store_tx: Arc<Mutex<Option<mpsc::Sender<CalendarWorkerMessage>>>>,
}

impl ServiceHarness {
    fn new(status: CalendarAuthStatus) -> Self {
        let auth = Arc::new(Mutex::new(status));
        let auth_reads = Arc::new(AtomicUsize::new(0));
        let stores_created = Arc::new(AtomicUsize::new(0));
        let fetches = Arc::new(Mutex::new(Vec::new()));
        let published = Arc::new(Mutex::new(Vec::new()));
        let session = Arc::new(Mutex::new(NotchSession::start(
            NotchConfig::default(),
            FakePlatform::new(vec![macbook_display()]),
        )));

        let sink: EventSink = {
            let session = Arc::clone(&session);
            let published = Arc::clone(&published);
            Arc::new(move |event| {
                if let PlatformEvent::CalendarAuthChanged(status) = event
                    && let Ok(mut guard) = published.lock()
                {
                    guard.push(status);
                }
                if let Ok(mut session) = session.lock() {
                    session.dispatch(event);
                }
            })
        };
        let probe: StatusProbe = {
            let auth = Arc::clone(&auth);
            Arc::new(move || *auth.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
        };
        let backend_sink = Arc::clone(&sink);
        let backend_auth = Arc::clone(&auth);
        let backend_reads = Arc::clone(&auth_reads);
        let backend_stores = Arc::clone(&stores_created);
        let service_stores = Arc::clone(&stores_created);
        let service_reads = Arc::clone(&auth_reads);
        let service_published = Arc::clone(&published);
        let backend_fetches = Arc::clone(&fetches);
        let store_tx = Arc::new(Mutex::new(None));
        let worker_tx = Arc::clone(&store_tx);
        let service = CalendarService::new(sink, probe, true, move |tx| {
            *worker_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(tx);
            HarnessBackend {
                auth: backend_auth,
                auth_reads: backend_reads,
                stores_created: backend_stores,
                fetches: backend_fetches,
                sink: backend_sink,
            }
        });
        Self {
            session,
            service,
            auth,
            auth_reads: service_reads,
            stores_created: service_stores,
            fetches,
            published: service_published,
            store_tx,
        }
    }

    fn dispatch(&mut self, event: PlatformEvent) {
        let mut session = self
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session.dispatch(event);
    }

    fn pump(&mut self) {
        loop {
            let commands = {
                let mut session = self
                    .session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let commands = session.platform().commands().to_vec();
                session.platform_mut().clear_commands();
                commands
            };
            if commands.is_empty() {
                break;
            }
            for command in commands {
                match command {
                    PlatformCommand::InitCalendar => self.service.init(),
                    PlatformCommand::RequestCalendarAccess => self.service.request_access(),
                    PlatformCommand::RefreshCalendar { week } => self.service.refresh(week),
                    PlatformCommand::RecheckCalendarAuth => self.service.recheck_auth(),
                    PlatformCommand::ShutdownCalendar => self.service.shutdown(),
                    _ => {}
                }
            }
        }
    }

    fn wait_for(&mut self, timeout: Duration, predicate: impl Fn(&Self) -> bool) -> bool {
        let start = Instant::now();
        loop {
            self.pump();
            if predicate(self) {
                return true;
            }
            if start.elapsed() > timeout {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn displayed_week_start(&self) -> Option<i64> {
        self.session.lock().ok().and_then(|session| {
            session
                .machine()
                .calendar()
                .snapshot()
                .map(CalendarWeekSnapshot::week_start_epoch_secs)
        })
    }

    fn fetches(&self) -> Vec<CalendarWeekRequest> {
        self.fetches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn clear_fetches(&self) {
        self.fetches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    fn set_auth(&self, status: CalendarAuthStatus) {
        *self
            .auth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = status;
    }

    fn published(&self) -> Vec<CalendarAuthStatus> {
        self.published
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn store_tx(&self) -> mpsc::Sender<CalendarWorkerMessage> {
        self.store_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .expect("the worker must be running")
    }

    fn open_calendar(&mut self) {
        self.dispatch(PlatformEvent::SetCalendarEnabled(true));
        self.dispatch(PlatformEvent::NotchClicked);
        assert!(
            self.wait_for(Duration::from_secs(2), |harness| harness
                .displayed_week_start()
                .is_some()),
            "the granted calendar must load its first week"
        );
    }
}

// Opening Settings fires three rechecks (open, became-key, pane switch). When the grant has
// just become visible, at most one of them may turn into a week fetch.
#[test]
fn opening_settings_triggers_at_most_one_fetch() {
    let mut harness = ServiceHarness::new(CalendarAuthStatus::NotDetermined);
    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.dispatch(PlatformEvent::NotchClicked);
    harness.pump();
    // Starts the lazy worker with a prompt store while access is still pending.
    harness.service.request_access();
    assert!(harness.service.is_worker_started());
    let wait = Instant::now();
    while harness.stores_created.load(Ordering::SeqCst) == 0
        && wait.elapsed() < Duration::from_secs(2)
    {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        harness.stores_created.load(Ordering::SeqCst) >= 1,
        "the prompt store must exist before authorization changes"
    );
    harness.set_auth(CalendarAuthStatus::Authorized);
    harness.clear_fetches();

    harness.service.recheck_auth();
    harness.service.recheck_auth();
    harness.service.recheck_auth();

    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| !harness
            .fetches()
            .is_empty()),
        "the newly granted authorization must load the week"
    );
    // Let any duplicate work that the old storm would have queued arrive.
    thread::sleep(Duration::from_millis(150));
    harness.pump();
    assert!(
        harness.fetches().len() <= 1,
        "opening Settings must trigger at most one fetch, got {:?}",
        harness.fetches()
    );
}

// With authorization unchanged and the desired week already loaded, a recheck reads TCC only
// and must not issue any EventKit week query.
#[test]
fn recheck_reads_auth_only() {
    let mut harness = ServiceHarness::new(CalendarAuthStatus::Authorized);
    harness.open_calendar();
    harness.clear_fetches();
    let reads_before = harness.auth_reads.load(Ordering::SeqCst);

    harness.service.recheck_auth();

    // Give the worker time to process the Recheck message.
    let wait = Instant::now();
    while harness.auth_reads.load(Ordering::SeqCst) == reads_before
        && wait.elapsed() < Duration::from_secs(1)
    {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        harness.auth_reads.load(Ordering::SeqCst) > reads_before,
        "recheck must read authorization status"
    );
    thread::sleep(Duration::from_millis(80));
    harness.pump();
    assert!(
        harness.fetches().is_empty(),
        "recheck while authorized and loaded must not fetch a week: {:?}",
        harness.fetches()
    );
}

struct BlockingBackend {
    started: Arc<AtomicUsize>,
    gate: Arc<(Mutex<bool>, Condvar)>,
    fetches: Arc<Mutex<Vec<CalendarWeekRequest>>>,
    sink: EventSink,
}

impl BlockingBackend {
    fn perform_fetch(&self, week: CalendarWeekRequest) -> FetchedWeek {
        self.fetches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(week);
        let first = self.started.fetch_add(1, Ordering::SeqCst) == 0;
        if first {
            let (lock, condvar) = &*self.gate;
            let mut open = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while !*open {
                open = condvar
                    .wait(open)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }
        FetchedWeek {
            snapshot: snapshot_for_request(week, NOW),
            now_epoch_secs: NOW,
        }
    }
}

impl CalendarBackend for BlockingBackend {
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
        week: CalendarWeekRequest,
        _trusted: TrustedCalendarGrants,
    ) {
        let fetched = self.perform_fetch(week);
        (self.sink)(PlatformEvent::CalendarUpdated {
            snapshot: fetched.snapshot,
            now_epoch_secs: fetched.now_epoch_secs,
        });
    }

    fn fetch_week_result(
        &mut self,
        _store: &(),
        week: CalendarWeekRequest,
        _trusted: TrustedCalendarGrants,
    ) -> Option<FetchedWeek> {
        Some(self.perform_fetch(week))
    }

    fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
        true
    }
}

// Latest-wins: a response for an older requested week arriving after a newer request was made
// must be discarded instead of overwriting the newer week.
#[test]
fn out_of_order_stale_generation_is_dropped() {
    let week_a = current_week_start(NOW) - 7 * DAY;
    let week_b = current_week_start(NOW) + 7 * DAY;
    let started = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let fetches = Arc::new(Mutex::new(Vec::new()));
    let delivered = Arc::new(Mutex::new(Vec::new()));

    let sink: EventSink = {
        let delivered = Arc::clone(&delivered);
        Arc::new(move |event| {
            if let PlatformEvent::CalendarUpdated { snapshot, .. } = event
                && let Ok(mut guard) = delivered.lock()
            {
                guard.push(snapshot.week_start_epoch_secs());
            }
        })
    };
    let probe: StatusProbe = Arc::new(|| CalendarAuthStatus::Authorized);
    let backend_started = Arc::clone(&started);
    let backend_gate = Arc::clone(&gate);
    let backend_fetches = Arc::clone(&fetches);
    let backend_sink = Arc::clone(&sink);
    let mut service = CalendarService::new(sink, probe, true, move |_tx| BlockingBackend {
        started: backend_started,
        gate: backend_gate,
        fetches: backend_fetches,
        sink: backend_sink,
    });
    service.init();
    assert!(service.is_worker_started());

    service.refresh(CalendarWeekRequest::WeekStart(week_a));
    let wait = Instant::now();
    while started.load(Ordering::SeqCst) == 0 && wait.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        started.load(Ordering::SeqCst) >= 1,
        "the first week query must be in flight"
    );

    service.refresh(CalendarWeekRequest::WeekStart(week_b));
    {
        let (lock, condvar) = &*gate;
        *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
        condvar.notify_all();
    }

    let wait = Instant::now();
    while fetches.lock().map_or(0, |guard| guard.len()) < 2
        && wait.elapsed() < Duration::from_secs(2)
    {
        thread::sleep(Duration::from_millis(2));
    }
    thread::sleep(Duration::from_millis(80));
    assert_eq!(
        *delivered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        vec![week_b],
        "only the latest desired week response may be delivered (fetches: {:?})",
        fetches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    );
    service.shutdown();
}

// A store change without the core machine connected must not fetch from a worker-private
// bypass; the worker publishes the core store-changed event and the core owns the refresh.
#[test]
fn store_change_does_not_fetch_without_core() {
    let fetches = Arc::new(Mutex::new(Vec::new()));
    let store_tx = Arc::new(Mutex::new(None));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink: EventSink = {
        let events = Arc::clone(&events);
        Arc::new(move |event| {
            if let Ok(mut guard) = events.lock() {
                guard.push(format!("{event:?}"));
            }
        })
    };
    let probe: StatusProbe = Arc::new(|| CalendarAuthStatus::Authorized);
    let backend_fetches = Arc::clone(&fetches);
    let backend_sink = Arc::clone(&sink);
    let worker_tx = Arc::clone(&store_tx);
    let mut service = CalendarService::new(sink, probe, true, move |tx| {
        *worker_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(tx);
        HarnessBackend {
            auth: Arc::new(Mutex::new(CalendarAuthStatus::Authorized)),
            auth_reads: Arc::new(AtomicUsize::new(0)),
            stores_created: Arc::new(AtomicUsize::new(0)),
            fetches: backend_fetches,
            sink: backend_sink,
        }
    });
    service.init();
    assert!(service.is_worker_started());
    let tx = store_tx
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .expect("worker channel");
    tx.send(CalendarWorkerMessage::StoreChanged).expect("send");

    let wait = Instant::now();
    while wait.elapsed() < Duration::from_millis(400) {
        let fetched = !fetches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty();
        let saw_event = events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|event| event.contains("CalendarStoreChanged"));
        if fetched || saw_event {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        fetches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "a store change must not fetch through a worker-private path"
    );
    assert!(
        events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|event| event.contains("CalendarStoreChanged")),
        "the store change must be published to the core as CalendarStoreChanged"
    );
    service.shutdown();
}

// One service truth owns authorization state: its accessor always agrees with the last
// published transition, stale rechecks add no duplicate transition, and revocation updates
// the same cell.
#[test]
fn calendar_service_is_the_single_owner_of_auth_state() {
    let mut harness = ServiceHarness::new(CalendarAuthStatus::NotDetermined);
    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.dispatch(PlatformEvent::NotchClicked);
    harness.pump();

    assert_eq!(
        harness.service.auth_status(),
        Some(CalendarAuthStatus::NotDetermined),
        "init records the initial truth on the service"
    );
    assert_eq!(
        harness.published().last().copied(),
        harness.service.auth_status()
    );

    harness.service.request_access();
    let wait = Instant::now();
    while harness.stores_created.load(Ordering::SeqCst) == 0
        && wait.elapsed() < Duration::from_secs(2)
    {
        thread::sleep(Duration::from_millis(2));
    }
    harness.set_auth(CalendarAuthStatus::Authorized);
    harness.service.recheck_auth();
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness
            .service
            .auth_status()
            == Some(CalendarAuthStatus::Authorized)),
        "the worker observation updates the service auth truth: {:?}",
        harness.service.auth_status()
    );
    assert_eq!(
        harness.published().last().copied(),
        Some(CalendarAuthStatus::Authorized)
    );
    let transitions_after_authorized = harness.published().len();

    // Repeated rechecks on the same observed status are deduplicated by the single truth.
    harness.service.recheck_auth();
    harness.service.recheck_auth();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        harness.published().len(),
        transitions_after_authorized,
        "unchanged rechecks must not publish duplicate auth transitions"
    );

    harness.set_auth(CalendarAuthStatus::Denied);
    harness.service.recheck_auth();
    let wait = Instant::now();
    while harness.service.auth_status() != Some(CalendarAuthStatus::Denied)
        && wait.elapsed() < Duration::from_secs(2)
    {
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        harness.service.auth_status(),
        Some(CalendarAuthStatus::Denied),
        "revocation updates the same single auth truth"
    );
    assert_eq!(
        harness.published().last().copied(),
        Some(CalendarAuthStatus::Denied)
    );
    assert_eq!(
        harness.published().len(),
        transitions_after_authorized + 1,
        "one transition per real auth change: {:?}",
        harness.published()
    );
}

// The desired week becomes an absolute WeekStart once loaded and request_generation is
// monotonic across navigation/refresh requests.
#[test]
fn desired_week_is_absolute_and_request_generation_is_monotonic() {
    let mut harness = ServiceHarness::new(CalendarAuthStatus::Authorized);
    harness.open_calendar();
    let first = harness.service.desired();
    assert_eq!(
        first.request,
        CalendarWeekRequest::WeekStart(current_week_start(NOW)),
        "a loaded week is pinned by its absolute start"
    );
    assert!(
        first.generation >= 1,
        "the initial fetch has a request generation"
    );

    harness.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: 1 });
    let next_week = current_week_start(NOW) + 7 * DAY;
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness
            .displayed_week_start()
            == Some(next_week)),
        "the next week must load"
    );
    let second = harness.service.desired();
    assert_eq!(second.request, CalendarWeekRequest::WeekStart(next_week));
    assert!(
        second.generation > first.generation,
        "generation must increase: {} -> {}",
        first.generation,
        second.generation
    );
    assert_eq!(harness.service.request_generation(), second.generation);
}

// Store change refreshes the displayed week (not week 0) through the core path:
// worker event -> NotchSession -> RefreshCalendar { displayed week } -> service fetch.
#[test]
fn store_change_refreshes_displayed_week_through_core_path() {
    let mut harness = ServiceHarness::new(CalendarAuthStatus::Authorized);
    harness.open_calendar();
    harness.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: 1 });
    let next_week = current_week_start(NOW) + 7 * DAY;
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness
            .displayed_week_start()
            == Some(next_week)),
        "the navigated week must be displayed"
    );
    harness.clear_fetches();

    harness
        .store_tx()
        .send(CalendarWorkerMessage::StoreChanged)
        .expect("send store change");

    // The core machine must dispatch the refresh for the displayed absolute week.
    let wait = Instant::now();
    let mut core_commands = Vec::new();
    while wait.elapsed() < Duration::from_secs(2) {
        {
            let session = harness
                .session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            core_commands = session.platform().commands().to_vec();
        }
        if core_commands
            .iter()
            .any(|command| matches!(command, PlatformCommand::RefreshCalendar { .. }))
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        core_commands,
        vec![PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::WeekStart(next_week)
        }],
        "the core must dispatch one refresh for the displayed week"
    );

    harness.pump();
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| !harness
            .fetches()
            .is_empty()),
        "the core-dispatched refresh must fetch"
    );
    thread::sleep(Duration::from_millis(100));
    harness.pump();
    assert_eq!(
        harness.fetches(),
        vec![CalendarWeekRequest::WeekStart(next_week)],
        "the store change must fetch the displayed week exactly once"
    );
}
