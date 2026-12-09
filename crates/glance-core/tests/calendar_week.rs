//! Calendar week identity across collapse, midnight and background refreshes (#99).
//!
//! The fake EventKit backend resolves a week query against a fixed clock, exactly like the
//! macOS adapter resolves `NSCalendar` week boundaries against `NSDate::now()`. Tests move
//! that clock across a week boundary and assert which calendar week stays on screen.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use glance_core::calendar::{
    CalendarAuthStatus, CalendarDayBounds, CalendarWeekRequest, CalendarWeekSnapshot,
    DAYS_PER_WEEK, local_day_start_epoch_secs,
};
use glance_core::calendar_worker::{
    CalendarBackend, CalendarService, CalendarWorkerMessage, EventSink, StatusProbe,
    TrustedCalendarGrants,
};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};

// 2026-11-23 00:00:00 UTC (Monday)
const WEEK_START_UTC: i64 = 1_795_392_000;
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

fn snapshot_for_week(week_start: i64, now: i64) -> CalendarWeekSnapshot {
    let offset = ((week_start - current_week_start(now)) / (7 * DAY)) as i32;
    CalendarWeekSnapshot::new(
        offset,
        local_day_start_epoch_secs(now, 0) + DAY,
        week_bounds(week_start),
        Vec::new(),
        now,
    )
}

struct FakeLog {
    fetches: Vec<i64>,
}

struct FakeBackend {
    sink: EventSink,
    now: Arc<Mutex<i64>>,
    log: Arc<Mutex<FakeLog>>,
}

impl CalendarBackend for FakeBackend {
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
        let now = *self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let week_start = match week {
            CalendarWeekRequest::Today => current_week_start(now),
            CalendarWeekRequest::Offset(offset) => {
                current_week_start(now) + i64::from(offset) * 7 * DAY
            }
            CalendarWeekRequest::WeekStart(start) => start,
        };
        self.log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .fetches
            .push(week_start);
        (self.sink)(PlatformEvent::CalendarUpdated {
            snapshot: snapshot_for_week(week_start, now),
            now_epoch_secs: now,
        });
    }

    fn set_reminder_completed(&mut self, _store: &(), _id: &str, _completed: bool) -> bool {
        true
    }
}

struct WeekHarness {
    session: Arc<Mutex<NotchSession<FakePlatform>>>,
    service: CalendarService<FakeBackend>,
    now: Arc<Mutex<i64>>,
    log: Arc<Mutex<FakeLog>>,
    store_tx: Arc<Mutex<Option<mpsc::Sender<CalendarWorkerMessage>>>>,
}

impl WeekHarness {
    fn new(now: i64) -> Self {
        let now = Arc::new(Mutex::new(now));
        let log = Arc::new(Mutex::new(FakeLog {
            fetches: Vec::new(),
        }));
        let session = Arc::new(Mutex::new(NotchSession::start(
            NotchConfig::default(),
            FakePlatform::new(vec![macbook_display()]),
        )));

        let sink: EventSink = {
            let session = Arc::clone(&session);
            Arc::new(move |event| {
                if let Ok(mut session) = session.lock() {
                    session.dispatch(event);
                }
            })
        };
        let probe: StatusProbe = Arc::new(|| CalendarAuthStatus::Authorized);
        let backend_sink = Arc::clone(&sink);
        let backend_now = Arc::clone(&now);
        let backend_log = Arc::clone(&log);
        let store_tx = Arc::new(Mutex::new(None));
        let worker_tx = Arc::clone(&store_tx);
        let service = CalendarService::new(sink, probe, true, move |tx| {
            *worker_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(tx);
            FakeBackend {
                sink: backend_sink,
                now: backend_now,
                log: backend_log,
            }
        });
        Self {
            session,
            service,
            now,
            log,
            store_tx,
        }
    }

    fn store_tx(&self) -> mpsc::Sender<CalendarWorkerMessage> {
        self.store_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .expect("the worker must be running")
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
                    PlatformCommand::RefreshCalendar { week } => {
                        self.service.refresh(week);
                    }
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

    fn fetches(&self) -> Vec<i64> {
        self.log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .fetches
            .clone()
    }

    fn clear_fetches(&self) {
        self.log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .fetches
            .clear();
    }

    fn set_now(&self, now: i64) {
        *self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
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

// REG-196: see docs/regressions.md
#[test]
fn recheck_and_store_change_refresh_the_week_on_screen_not_week_zero() {
    let now = WEEK_START_UTC + DAY + 10 * HOUR; // Tuesday
    let mut harness = WeekHarness::new(now);
    harness.open_calendar();
    harness.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: 1 });
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness
            .displayed_week_start()
            == Some(WEEK_START_UTC + 7 * DAY)),
        "the next week must be on screen"
    );
    let next_week = WEEK_START_UTC + 7 * DAY;

    // Settings opening re-reads TCC. While the notch shows next week, the refresh that
    // follows must reload that week, not silently query the current week.
    harness.clear_fetches();
    harness.service.recheck_auth();
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| !harness
            .fetches()
            .is_empty()),
        "the recheck must refresh a week"
    );
    assert_eq!(
        harness.fetches(),
        vec![next_week],
        "a recheck while showing +1 must fetch +1, not week 0"
    );

    // The same rule for an EventKit store change, which coalesces but must keep the week.
    harness.clear_fetches();
    harness
        .store_tx()
        .send(CalendarWorkerMessage::StoreChanged)
        .expect("worker channel");
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| !harness
            .fetches()
            .is_empty()),
        "the store change must refresh a week"
    );
    assert_eq!(
        harness.fetches(),
        vec![next_week],
        "a store change while showing +1 must fetch +1, not week 0"
    );
    assert_eq!(harness.displayed_week_start(), Some(next_week));
}

// REG-196: see docs/regressions.md
#[test]
fn the_default_week_does_not_jump_at_the_week_boundary() {
    let now = WEEK_START_UTC + DAY + 10 * HOUR; // Tuesday
    let mut harness = WeekHarness::new(now);
    harness.open_calendar();
    assert_eq!(harness.displayed_week_start(), Some(WEEK_START_UTC));

    let after_boundary = WEEK_START_UTC + 7 * DAY + 60; // Monday 00:01
    harness.set_now(after_boundary);
    let fetches_before = harness.fetches().len();
    let fired = {
        let mut session = harness
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session
            .platform_mut()
            .fire_timer(TimerKind::CalendarMidnightRollover)
            .expect("the loaded week schedules one midnight rollover")
    };
    harness.dispatch(fired);
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness.fetches().len()
            > fetches_before),
        "the midnight refresh must answer"
    );

    assert_eq!(
        harness.displayed_week_start(),
        Some(WEEK_START_UTC),
        "an open notch keeps the week it showed across Sunday→Monday midnight"
    );
}

// REG-196: see docs/regressions.md
#[test]
fn midnight_keeps_the_same_calendar_week_on_screen_across_the_boundary() {
    let now = WEEK_START_UTC + DAY + 10 * HOUR; // Tuesday
    let mut harness = WeekHarness::new(now);
    harness.open_calendar();
    assert_eq!(harness.displayed_week_start(), Some(WEEK_START_UTC));

    // Browse next week, then cross into it at midnight on Sunday→Monday.
    harness.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: 1 });
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness
            .displayed_week_start()
            == Some(WEEK_START_UTC + 7 * DAY)),
        "the next week must load before the boundary"
    );

    let after_boundary = WEEK_START_UTC + 7 * DAY + 60; // Monday 00:01
    harness.set_now(after_boundary);
    let fetches_before = harness.fetches().len();
    let fired = {
        let mut session = harness
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session
            .platform_mut()
            .fire_timer(TimerKind::CalendarMidnightRollover)
            .expect("the loaded week schedules one midnight rollover")
    };
    harness.dispatch(fired);
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness.fetches().len()
            > fetches_before),
        "the midnight refresh must answer"
    );

    assert_eq!(
        harness.displayed_week_start(),
        Some(WEEK_START_UTC + 7 * DAY),
        "the open notch must keep showing the same calendar week at midnight"
    );

    // A week later the anchored week is in the past. An offset would now resolve to another
    // week; the absolute anchor must still query and show the same one.
    harness.set_now(WEEK_START_UTC + 14 * DAY + 60);
    let fetches_before = harness.fetches().len();
    let fired = {
        let mut session = harness
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session
            .platform_mut()
            .fire_timer(TimerKind::CalendarMidnightRollover)
            .expect("the refreshed week schedules the next midnight")
    };
    harness.dispatch(fired);
    assert!(
        harness.wait_for(Duration::from_secs(2), |harness| harness.fetches().len()
            > fetches_before),
        "the second midnight refresh must answer"
    );
    assert_eq!(
        harness.fetches().last().copied(),
        Some(WEEK_START_UTC + 7 * DAY),
        "an anchored week is still queried a week later"
    );
    assert_eq!(
        harness.displayed_week_start(),
        Some(WEEK_START_UTC + 7 * DAY),
        "the open notch still shows its anchored week"
    );
}
