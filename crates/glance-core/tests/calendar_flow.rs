//! Headless reproduction of the v1.3.3 "grant access, notch stays stuck" sequence.
//!
//! The product cannot be exercised on Linux against EventKit, so this file drives the real
//! `CalendarService` policy with a fake EventKit authorizer that models the parts of TCC the
//! bug depends on:
//! - a prompt completion delivered from a background thread, as Apple documents;
//! - the user's allow (`granted = true`) while the process's status read keeps returning
//!   `NotDetermined` (the per-process TCC cache / identity case);
//! - Reminders already denied, so the sequential reminders prompt cannot resolve;
//! - a pre-grant store that returns no data until it is recreated after the grant.
//!
//! It then drives the real `NotchSession` state machine with the service's events, exactly as
//! the notch does, and asserts the week appears without a relaunch.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekRequest, CalendarWeekSnapshot, local_day_start_epoch_secs,
};
use glance_core::calendar_worker::{
    CalendarBackend, CalendarService, CalendarWorkerMessage, EventSink, GrantKind, StatusProbe,
    TrustedCalendarGrants,
};
use glance_core::config::{AppConfig, ConfigStore};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};

const NOW: i64 = 1_800_000_000; // 2027-01-15 08:00:00 UTC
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

fn week_snapshot(event: bool, reminder: bool) -> CalendarWeekSnapshot {
    let today = local_day_start_epoch_secs(NOW, 0);
    let week_start = today - today.rem_euclid(7 * 86_400);
    let labels = [
        ("MON", "11"),
        ("TUE", "12"),
        ("WED", "13"),
        ("THU", "14"),
        ("FRI", "15"),
        ("SAT", "16"),
        ("SUN", "17"),
    ];
    let bounds = labels
        .into_iter()
        .enumerate()
        .map(|(index, (weekday, date))| CalendarDayBounds {
            start_epoch_secs: week_start + index as i64 * 86_400,
            end_epoch_secs: week_start + (index as i64 + 1) * 86_400,
            utc_offset_secs: 0,
            weekday_label: weekday.into(),
            date_label: date.into(),
        })
        .collect();
    let mut items = Vec::new();
    if event {
        items.push(CalendarItem {
            id: "ev-standup".into(),
            calendar_id: "cal-work".into(),
            title: "Morning Standup".into(),
            color: CalendarColor::DEFAULT_BLUE,
            start_epoch_secs: NOW + HOUR,
            end_epoch_secs: NOW + HOUR + 1_800,
            is_all_day: false,
            kind: CalendarItemKind::Event,
            utc_offset_secs: None,
        });
    }
    if reminder {
        items.push(CalendarItem {
            id: "rem-ship".into(),
            calendar_id: "rem-work".into(),
            title: "Ship the calendar fix".into(),
            color: CalendarColor::DEFAULT_ORANGE,
            start_epoch_secs: NOW + 2 * HOUR,
            end_epoch_secs: NOW + 2 * HOUR,
            is_all_day: false,
            kind: CalendarItemKind::Reminder { completed: false },
            utc_offset_secs: None,
        });
    }
    CalendarWeekSnapshot::new(0, today + 86_400, bounds, items, NOW)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrantTruth {
    Pending,
    Granted,
    Denied,
}

/// TCC truth vs. what this process's status read returns.
#[derive(Clone, Copy, Debug)]
struct AuthModel {
    /// What the user actually chose (the EventKit store can see this data).
    events: GrantTruth,
    reminders: GrantTruth,
    /// What `authorizationStatusForEntityType` reports for events in this process.
    events_status: CalendarAuthStatus,
    reminders_status: CalendarAuthStatus,
    /// Promote the cached status to `Authorized` on the next settle read (a short TCC lag).
    settle_on_read: bool,
    /// Keep reporting `NotDetermined` forever even though the user allowed (per-process TCC
    /// cache/identity case: only a relaunch sees the grant).
    stale_read: bool,
    /// Deliver the prompt completion from a background thread after this delay.
    completion_delay: Duration,
    /// Drop prompt completions entirely (simulates a lost/late callback).
    drop_completions: bool,
    /// Automatically grant both prompts when the fake backend is asked.
    auto_grant_events: bool,
    auto_grant_reminders: bool,
    /// What the completion block's `granted` argument says (the user's choice is in `events`).
    completion_reports_granted: bool,
}

impl Default for AuthModel {
    fn default() -> Self {
        Self {
            events: GrantTruth::Pending,
            reminders: GrantTruth::Pending,
            events_status: CalendarAuthStatus::NotDetermined,
            reminders_status: CalendarAuthStatus::NotDetermined,
            settle_on_read: false,
            stale_read: false,
            completion_delay: Duration::from_millis(10),
            drop_completions: false,
            auto_grant_events: true,
            auto_grant_reminders: true,
            completion_reports_granted: true,
        }
    }
}

impl AuthModel {
    fn combined(&self) -> CalendarAuthStatus {
        if self.events_status == CalendarAuthStatus::Authorized
            || self.reminders_status == CalendarAuthStatus::Authorized
        {
            CalendarAuthStatus::Authorized
        } else if self.events_status == CalendarAuthStatus::NotDetermined
            || self.reminders_status == CalendarAuthStatus::NotDetermined
        {
            CalendarAuthStatus::NotDetermined
        } else {
            CalendarAuthStatus::Denied
        }
    }
}

#[derive(Default)]
struct FakeLog {
    published: Vec<CalendarAuthStatus>,
    /// `(item_count, reminder_count)` of every delivered week.
    snapshots: Vec<(usize, usize)>,
    fetched: Vec<(u64, CalendarWeekRequest, usize)>,
    created: Vec<(u64, bool)>,
    event_requests: usize,
    reminder_requests: usize,
    settle_waits: usize,
    scheduled_rechecks: usize,
    sink_threads: Vec<String>,
}

struct FakeStore {
    generation: u64,
    sees_events: bool,
    sees_reminders: bool,
}

struct FakeBackend {
    tx: mpsc::Sender<CalendarWorkerMessage>,
    sink: EventSink,
    auth: Arc<Mutex<AuthModel>>,
    log: Arc<Mutex<FakeLog>>,
    events_granted: bool,
    reminders_granted: bool,
}

impl FakeBackend {
    fn new(
        tx: mpsc::Sender<CalendarWorkerMessage>,
        sink: EventSink,
        auth: Arc<Mutex<AuthModel>>,
        log: Arc<Mutex<FakeLog>>,
    ) -> Self {
        Self {
            tx,
            sink,
            auth,
            log,
            events_granted: false,
            reminders_granted: false,
        }
    }

    fn complete_on_thread(&self, kind: GrantKind, granted: bool, delay: Duration) {
        let tx = self.tx.clone();
        let auth = Arc::clone(&self.auth);
        let (drop, report_granted) = auth.lock().map_or((false, granted), |model| {
            (model.drop_completions, model.completion_reports_granted)
        });
        if drop {
            return;
        }
        thread::spawn(move || {
            thread::sleep(delay);
            if let Ok(mut model) = auth.lock() {
                match kind {
                    GrantKind::Events => {
                        if granted {
                            model.events = GrantTruth::Granted;
                        } else if model.events == GrantTruth::Pending {
                            model.events = GrantTruth::Denied;
                        }
                        if model.settle_on_read || model.stale_read {
                            // The daemon commits later, or this process keeps its stale read.
                        } else {
                            model.events_status = if granted {
                                CalendarAuthStatus::Authorized
                            } else {
                                CalendarAuthStatus::Denied
                            };
                        }
                    }
                    GrantKind::Reminders => {
                        if granted {
                            model.reminders = GrantTruth::Granted;
                        } else if model.reminders == GrantTruth::Pending {
                            model.reminders = GrantTruth::Denied;
                        }
                        if !model.settle_on_read && !model.stale_read {
                            model.reminders_status = if granted {
                                CalendarAuthStatus::Authorized
                            } else {
                                CalendarAuthStatus::Denied
                            };
                        }
                    }
                }
            }
            tx.send(CalendarWorkerMessage::GrantCompleted {
                kind,
                granted: report_granted,
            })
            .ok();
        });
    }
}

impl CalendarBackend for FakeBackend {
    type Store = FakeStore;

    fn authorization_status(&self) -> CalendarAuthStatus {
        self.auth
            .lock()
            .map(|model| model.combined())
            .unwrap_or(CalendarAuthStatus::NotDetermined)
    }

    fn create_store(&mut self) -> FakeStore {
        let generation = {
            let mut log = self
                .log
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let generation = log.created.len() as u64 + 1;
            log.created.push((generation, self.events_granted));
            generation
        };
        FakeStore {
            generation,
            sees_events: self.events_granted,
            sees_reminders: self.reminders_granted,
        }
    }

    fn request_events_access(&mut self, _store: &FakeStore) {
        let auto = {
            let mut log = self
                .log
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            log.event_requests += 1;
            self.auth.lock().is_ok_and(|model| model.auto_grant_events)
        };
        if auto {
            self.events_granted = true;
            let delay = self
                .auth
                .lock()
                .map(|model| model.completion_delay)
                .unwrap_or(Duration::from_millis(10));
            self.complete_on_thread(GrantKind::Events, true, delay);
        }
    }

    fn request_reminders_access(&mut self, _store: &FakeStore) {
        let auto = {
            let mut log = self
                .log
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            log.reminder_requests += 1;
            self.auth
                .lock()
                .is_ok_and(|model| model.auto_grant_reminders)
        };
        if auto {
            self.reminders_granted = true;
            let delay = self
                .auth
                .lock()
                .map(|model| model.completion_delay)
                .unwrap_or(Duration::from_millis(10));
            self.complete_on_thread(GrantKind::Reminders, true, delay);
        }
    }

    fn fetch_week(
        &mut self,
        store: &FakeStore,
        week: CalendarWeekRequest,
        trusted: TrustedCalendarGrants,
    ) {
        // Production `deliver_week_snapshot` queries an entity when TCC reports FullAccess, or
        // when TCC caches NotDetermined and this process already received a trusted grant for
        // that entity (#179); a revoked/denied grant always yields an empty week.
        let (events_allowed, reminders_allowed) = self
            .auth
            .lock()
            .map(|model| {
                let can_query = |status: CalendarAuthStatus, trusted_entity: bool| {
                    status == CalendarAuthStatus::Authorized
                        || (status == CalendarAuthStatus::NotDetermined && trusted_entity)
                };
                (
                    model.events != GrantTruth::Denied
                        && can_query(model.events_status, trusted.events),
                    model.reminders != GrantTruth::Denied
                        && can_query(model.reminders_status, trusted.reminders),
                )
            })
            .unwrap_or((false, false));
        let snapshot = week_snapshot(
            store.sees_events && events_allowed,
            store.sees_reminders && reminders_allowed,
        );
        let items = snapshot.days().iter().map(|day| day.item_count()).sum();
        {
            let mut log = self
                .log
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            log.fetched.push((store.generation, week, items));
        }
        (self.sink)(PlatformEvent::CalendarUpdated {
            snapshot,
            now_epoch_secs: NOW,
        });
    }

    fn set_reminder_completed(&mut self, _store: &FakeStore, _id: &str, _completed: bool) -> bool {
        true
    }

    fn entity_status(&self, kind: GrantKind) -> CalendarAuthStatus {
        self.auth
            .lock()
            .map(|model| match kind {
                GrantKind::Events => model.events_status,
                GrantKind::Reminders => model.reminders_status,
            })
            .unwrap_or(CalendarAuthStatus::NotDetermined)
    }

    fn wait_for_settled_status(&self) -> CalendarAuthStatus {
        if let Ok(mut log) = self.log.lock() {
            log.settle_waits += 1;
        }
        if let Ok(mut model) = self.auth.lock()
            && model.settle_on_read
        {
            if model.events == GrantTruth::Granted {
                model.events_status = CalendarAuthStatus::Authorized;
            }
            if model.reminders == GrantTruth::Granted {
                model.reminders_status = CalendarAuthStatus::Authorized;
            }
            model.settle_on_read = false;
        }
        self.authorization_status()
    }

    fn schedule_recheck(&self, _delay: Duration) {
        if let Ok(mut log) = self.log.lock() {
            log.scheduled_rechecks += 1;
        }
    }
}

struct FlowHarness {
    session: Arc<Mutex<NotchSession<FakePlatform>>>,
    service: CalendarService<FakeBackend>,
    auth: Arc<Mutex<AuthModel>>,
    log: Arc<Mutex<FakeLog>>,
    saved_config: Option<AppConfig>,
}

impl FlowHarness {
    fn new(auth: AuthModel) -> Self {
        let auth = Arc::new(Mutex::new(auth));
        let log = Arc::new(Mutex::new(FakeLog::default()));
        let session = Arc::new(Mutex::new(NotchSession::start(
            NotchConfig::default(),
            FakePlatform::new(vec![macbook_display()]),
        )));

        let sink: EventSink = {
            let log = Arc::clone(&log);
            let session = Arc::clone(&session);
            Arc::new(move |event| {
                let thread_name = thread::current().name().unwrap_or("unnamed").to_string();
                if let Ok(mut log) = log.lock() {
                    match &event {
                        PlatformEvent::CalendarAuthChanged(status) => log.published.push(*status),
                        PlatformEvent::CalendarUpdated { snapshot, .. } => {
                            let items = snapshot.days().iter().map(|day| day.item_count()).sum();
                            let reminders = snapshot
                                .days()
                                .iter()
                                .flat_map(|day| day.items())
                                .filter(|item| item.is_reminder())
                                .count();
                            log.snapshots.push((items, reminders));
                            log.sink_threads.push(thread_name);
                        }
                        _ => {}
                    }
                }
                if let Ok(mut session) = session.lock() {
                    session.dispatch(event);
                }
            })
        };

        let probe: StatusProbe = {
            let auth = Arc::clone(&auth);
            Arc::new(move || {
                auth.lock()
                    .map(|model| model.combined())
                    .unwrap_or(CalendarAuthStatus::NotDetermined)
            })
        };
        let backend_sink = Arc::clone(&sink);
        let backend_auth = Arc::clone(&auth);
        let backend_log = Arc::clone(&log);
        let service = CalendarService::new(sink, probe, true, move |tx| {
            FakeBackend::new(tx, backend_sink, backend_auth, backend_log)
        });

        Self {
            session,
            service,
            auth,
            log,
            saved_config: None,
        }
    }

    /// Revokes Calendar and Reminders access in System Settings, as the user can at any time.
    fn revoke_access(&self) {
        let mut auth = self
            .auth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        auth.events = GrantTruth::Denied;
        auth.reminders = GrantTruth::Denied;
        auth.events_status = CalendarAuthStatus::Denied;
        auth.reminders_status = CalendarAuthStatus::Denied;
    }

    fn dispatch(&mut self, event: PlatformEvent) {
        let mut session = self
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session.dispatch(event);
    }

    fn is_expanded(&self) -> bool {
        self.session
            .lock()
            .map(|session| session.machine().is_expanded())
            .unwrap_or(false)
    }

    /// Executes the commands the machine just emitted, as the app's command sink would.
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
                    PlatformCommand::RefreshCalendar { week } => {
                        self.service.refresh(week);
                    }
                    PlatformCommand::RecheckCalendarAuth => self.service.recheck_auth(),
                    PlatformCommand::ShutdownCalendar => self.service.shutdown(),
                    PlatformCommand::SaveConfig(config) => {
                        self.saved_config = Some(*config);
                    }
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

    fn calendar_auth(&self) -> CalendarAuthStatus {
        self.session
            .lock()
            .map(|session| session.machine().calendar().auth_status())
            .unwrap_or(CalendarAuthStatus::Disabled)
    }

    fn has_week(&self) -> bool {
        self.session
            .lock()
            .map(|session| session.machine().calendar().snapshot().is_some())
            .unwrap_or(false)
    }

    fn week_items(&self) -> usize {
        self.session
            .lock()
            .ok()
            .and_then(|session| {
                session
                    .machine()
                    .calendar()
                    .snapshot()
                    .map(|snapshot| snapshot.days().iter().map(|day| day.item_count()).sum())
            })
            .unwrap_or(0)
    }

    fn log(&self) -> std::sync::MutexGuard<'_, FakeLog> {
        self.log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn open_notch(harness: &mut FlowHarness) {
    harness.dispatch(PlatformEvent::NotchClicked);
    harness.pump();
    assert!(harness.is_expanded(), "the notch must be open for the flow");
}

// REG-050: see docs/regressions.md
#[test]
fn user_sequence_enable_grant_shows_the_week_without_a_relaunch() {
    // The user allows the Calendar prompt, but this process keeps reading NotDetermined and
    // Reminders were denied earlier, so the sequential reminder request cannot produce a
    // second completion. This is the reported stuck state.
    let auth = AuthModel {
        stale_read: true,
        reminders: GrantTruth::Denied,
        reminders_status: CalendarAuthStatus::Denied,
        auto_grant_reminders: false,
        ..AuthModel::default()
    };
    let mut harness = FlowHarness::new(auth);
    open_notch(&mut harness);

    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.pump();
    assert_eq!(harness.calendar_auth(), CalendarAuthStatus::NotDetermined);

    harness.dispatch(PlatformEvent::CalendarAccessRequested);
    harness.pump();

    let granted = harness.wait_for(Duration::from_secs(2), |harness| {
        harness.calendar_auth() == CalendarAuthStatus::Authorized && harness.has_week()
    });
    let auth_now = harness.calendar_auth();
    let week_now = harness.has_week();
    let report = {
        let log = harness.log();
        (
            log.published.clone(),
            log.fetched.clone(),
            log.event_requests,
            log.reminder_requests,
        )
    };
    assert!(
        granted,
        "the grant must show the week in this run: auth={auth_now:?} week={week_now} published={:?} fetched={:?} events={} reminders={}",
        report.0, report.1, report.2, report.3,
    );
    assert_eq!(
        harness.week_items(),
        1,
        "the events granted by the prompt must be visible"
    );
    let (created, fetched, sink_threads) = {
        let log = harness.log();
        (
            log.created.clone(),
            log.fetched.clone(),
            log.sink_threads.clone(),
        )
    };
    assert!(
        created.len() >= 2,
        "the pre-grant store must be replaced: {created:?}"
    );
    let first_post_grant_fetch = fetched
        .iter()
        .find(|(generation, _, _)| *generation >= 2)
        .copied();
    assert!(
        first_post_grant_fetch.is_some_and(|(_, _, items)| items == 1),
        "the post-grant fetch must use the fresh store and see data: {fetched:?}"
    );
    assert!(
        sink_threads.iter().all(|name| name != "main"),
        "completions/fetches are delivered off the UI thread: {sink_threads:?}"
    );
    assert!(
        harness.log().scheduled_rechecks >= 1,
        "a trusted grant whose status read is stale must schedule one recheck"
    );
}

// REG-052: see docs/regressions.md
#[test]
fn second_cta_press_after_a_lost_completion_reissues_the_prompt() {
    let auth = AuthModel {
        drop_completions: true,
        auto_grant_events: false,
        auto_grant_reminders: false,
        ..AuthModel::default()
    };
    let mut harness = FlowHarness::new(auth);
    open_notch(&mut harness);
    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.pump();
    harness.dispatch(PlatformEvent::CalendarAccessRequested);
    harness.pump();
    assert!(
        harness.wait_for(Duration::from_secs(1), |harness| {
            harness.log().event_requests == 1
        }),
        "the first press must issue one prompt"
    );
    assert_eq!(harness.calendar_auth(), CalendarAuthStatus::NotDetermined);

    // The completion never arrived; the user clicks the still-visible CTA again. It must
    // re-arm instead of hitting an in-flight latch forever.
    harness.dispatch(PlatformEvent::CalendarAccessRequested);
    harness.pump();
    assert!(
        harness.wait_for(Duration::from_secs(1), |harness| {
            harness.log().event_requests >= 2
        }),
        "a second press must re-request, not be a dead no-op: {:?}",
        harness.log().event_requests
    );
}

// REG-051: see docs/regressions.md
#[test]
fn a_grant_whose_completion_precedes_the_status_write_is_applied() {
    // The completion fires before TCC's write is visible: the product must give the daemon a
    // bounded moment (or trust the completion) instead of skipping the fetch.
    let auth = AuthModel {
        settle_on_read: true,
        auto_grant_reminders: false,
        reminders: GrantTruth::Denied,
        reminders_status: CalendarAuthStatus::Denied,
        ..AuthModel::default()
    };
    let mut harness = FlowHarness::new(auth);
    open_notch(&mut harness);
    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.pump();
    harness.dispatch(PlatformEvent::CalendarAccessRequested);
    harness.pump();

    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| {
            harness.calendar_auth() == CalendarAuthStatus::Authorized && harness.has_week()
        }),
        "a settlement re-read must apply the grant: auth={:?} week={}",
        harness.calendar_auth(),
        harness.has_week()
    );
}

#[test]
fn a_completion_that_reports_no_grant_is_recovered_by_the_settled_status_read() {
    // Reverse race: the completion block reports not-granted (write-only choice or a stale
    // result) while TCC actually committed full access. The bounded settle read must recover.
    let auth = AuthModel {
        settle_on_read: true,
        completion_reports_granted: false,
        auto_grant_reminders: false,
        reminders: GrantTruth::Denied,
        reminders_status: CalendarAuthStatus::Denied,
        ..AuthModel::default()
    };
    let mut harness = FlowHarness::new(auth);
    open_notch(&mut harness);
    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.pump();
    harness.dispatch(PlatformEvent::CalendarAccessRequested);
    harness.pump();

    let recovered = harness.wait_for(Duration::from_secs(2), |harness| {
        harness.calendar_auth() == CalendarAuthStatus::Authorized && harness.has_week()
    });
    let (auth, week, published, fetched, settles, created) = {
        let log = harness.log();
        (
            harness.calendar_auth(),
            harness.has_week(),
            log.published.clone(),
            log.fetched.clone(),
            log.settle_waits,
            log.created.clone(),
        )
    };
    assert!(
        recovered,
        "settle recover: auth={auth:?} week={week} published={published:?} fetched={fetched:?} settles={settles} created={created:?}"
    );
    assert!(
        harness.log().settle_waits >= 1,
        "the not-granted completion must re-read after a bounded settle"
    );
}

// REG-055: see docs/regressions.md
#[test]
fn events_grant_still_asks_for_reminders_sequentially() {
    let auth = AuthModel {
        auto_grant_reminders: true,
        ..AuthModel::default()
    };
    let mut harness = FlowHarness::new(auth);
    open_notch(&mut harness);
    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.pump();
    harness.dispatch(PlatformEvent::CalendarAccessRequested);
    harness.pump();

    let both = harness.wait_for(Duration::from_secs(2), |harness| {
        harness.calendar_auth() == CalendarAuthStatus::Authorized
            && harness.has_week()
            && harness.week_items() == 2
    });
    let (event_requests, reminder_requests) = {
        let log = harness.log();
        (log.event_requests, log.reminder_requests)
    };
    assert!(
        both,
        "events then reminders must both land: requests events={event_requests} reminders={reminder_requests} items={} auth={:?}",
        harness.week_items(),
        harness.calendar_auth()
    );
    assert_eq!(
        reminder_requests, 1,
        "the events completion must ask for reminders once"
    );
}

// REG-053: see docs/regressions.md
#[test]
fn enabling_and_granting_persist_calendar_enabled_and_a_restart_shows_the_week() {
    let mut harness = FlowHarness::new(AuthModel::default());
    open_notch(&mut harness);
    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.pump();
    harness.dispatch(PlatformEvent::CalendarAccessRequested);
    harness.pump();
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness.has_week()),
        "the first grant must show the week"
    );

    let saved = harness
        .saved_config
        .clone()
        .expect("enabling Calendar must persist config immediately");
    assert!(saved.calendar_enabled);

    // Restart-equivalent: write through the same ConfigStore the app's SaveConfig command
    // uses, reload it, start a new session. Calendar must be enabled without another click.
    let dir = std::env::temp_dir().join(format!(
        "glance-calendar-restart-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    let store = ConfigStore::new(dir.join("config.toml"));
    store.save(&saved).expect("write config");
    let reloaded = store.load().expect("reload config");
    assert!(reloaded.calendar_enabled);
    std::fs::remove_dir_all(&dir).ok();
    let mut restarted =
        NotchSession::start_with_config(reloaded, FakePlatform::new(vec![macbook_display()]));
    assert!(restarted.machine().calendar().is_enabled());
    restarted.dispatch(PlatformEvent::NotchClicked);
    assert!(
        restarted
            .platform()
            .commands()
            .contains(&PlatformCommand::InitCalendar),
        "an enabled Calendar initializes on first show after restart"
    );
    restarted.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    restarted.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: week_snapshot(true, false),
        now_epoch_secs: NOW,
    });
    assert!(
        restarted.machine().calendar().snapshot().is_some(),
        "the restarted session must render a week"
    );
}

// REG-T98-1: see docs/regressions.md
#[test]
fn revoking_access_after_a_grant_replaces_the_week_with_the_permission_prompt() {
    // The user grants Calendar, sees a week, then revokes it in System Settings while the
    // notch is open. The next passive refresh (a collapse/expand) must publish the Denied
    // downgrade and query nothing: an empty week under "Authorized" looks like "No events"
    // instead of the permission CTA.
    let mut harness = FlowHarness::new(AuthModel::default());
    open_notch(&mut harness);
    harness.dispatch(PlatformEvent::SetCalendarEnabled(true));
    harness.pump();
    harness.dispatch(PlatformEvent::CalendarAccessRequested);
    harness.pump();
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| {
            harness.calendar_auth() == CalendarAuthStatus::Authorized
                && harness.has_week()
                && harness.week_items() == 2
        }),
        "the grant must show both granted items before the revoke: auth={:?} week={} items={}",
        harness.calendar_auth(),
        harness.has_week(),
        harness.week_items()
    );

    harness.revoke_access();
    // Let any fetch already queued by the grant finish before counting.
    let settle = Instant::now();
    let mut last_len = harness.log().fetched.len();
    while settle.elapsed() < Duration::from_millis(300) {
        thread::sleep(Duration::from_millis(20));
        let len = harness.log().fetched.len();
        if len == last_len {
            break;
        }
        last_len = len;
    }
    let fetches_before = harness.log().fetched.len();

    // The notch is collapsed and re-expanded: an authorized machine asks for a refresh.
    harness.dispatch(PlatformEvent::EscapePressed);
    harness.dispatch(PlatformEvent::NotchClicked);
    harness.pump();

    let denied = harness.wait_for(Duration::from_secs(2), |harness| {
        harness.calendar_auth() == CalendarAuthStatus::Denied
    });
    let (week, published, fetched) = {
        let log = harness.log();
        (
            harness.has_week(),
            log.published.clone(),
            log.fetched.clone(),
        )
    };
    assert!(
        denied,
        "revocation must reach the UI as Denied, not stay Authorized: published={published:?} fetched={fetched:?}"
    );
    assert!(
        !week,
        "the revoked week must not stay rendered under the permission prompt"
    );
    assert_eq!(
        fetched.len(),
        fetches_before,
        "a refresh without authorization must not query EventKit: {fetched:?}"
    );
}

// REG-054: see docs/regressions.md
#[test]
fn authorized_expand_refetches_a_missing_week() {
    // The grant happened, but the first fetch was lost (worker restart, dropped event). A new
    // hover must ask for the week instead of returning to an empty expanded notch.
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::EscapePressed);
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        session.platform().commands().iter().any(|command| matches!(
            command,
            PlatformCommand::RefreshCalendar {
                week: CalendarWeekRequest::Today
            }
        )),
        "an authorized expand with no snapshot must refetch: {:?}",
        session.platform().commands()
    );
}
