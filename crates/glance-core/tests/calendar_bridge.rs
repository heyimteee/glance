use std::time::Duration;

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekRequest, CalendarWeekSnapshot, DAYS_PER_WEEK, local_day_start_epoch_secs,
};
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};

// 2026-11-23 00:00:00 UTC (Monday)
const WEEK_START_UTC: i64 = 1_795_392_000;
// 2026-11-24 00:00:00 UTC (Tuesday)
const DAY_START_UTC: i64 = 1_795_478_400;
const HOUR: i64 = 3_600;
const MIN: i64 = 60;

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

fn week_bounds(week_start: i64) -> Vec<CalendarDayBounds> {
    const LABELS: [(&str, &str); DAYS_PER_WEEK] = [
        ("MON", "23"),
        ("TUE", "24"),
        ("WED", "25"),
        ("THU", "26"),
        ("FRI", "27"),
        ("SAT", "28"),
        ("SUN", "29"),
    ];
    LABELS
        .into_iter()
        .enumerate()
        .map(|(index, (weekday, date))| CalendarDayBounds {
            start_epoch_secs: week_start + index as i64 * 24 * HOUR,
            end_epoch_secs: week_start + (index as i64 + 1) * 24 * HOUR,
            utc_offset_secs: 0,
            weekday_label: weekday.into(),
            date_label: date.into(),
        })
        .collect()
}

fn sample_snapshot(now: i64) -> CalendarWeekSnapshot {
    let week_offset = if now < WEEK_START_UTC {
        -1
    } else if now < WEEK_START_UTC + 7 * 24 * HOUR {
        0
    } else {
        1
    };
    let week_start = WEEK_START_UTC + week_offset as i64 * 7 * 24 * HOUR;
    CalendarWeekSnapshot::new(
        week_offset,
        local_day_start_epoch_secs(now, 0) + 24 * HOUR,
        week_bounds(week_start),
        vec![
            CalendarItem {
                id: "ev-standup".into(),
                calendar_id: "cal-work".into(),
                title: "Morning Standup".into(),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: DAY_START_UTC + 10 * HOUR,
                end_epoch_secs: DAY_START_UTC + 10 * HOUR + 30 * MIN,
                is_all_day: false,
                utc_offset_secs: None,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "rem-ship".into(),
                calendar_id: "rem-work".into(),
                title: "Ship Calendar PR".into(),
                color: CalendarColor::DEFAULT_ORANGE,
                start_epoch_secs: DAY_START_UTC + 14 * HOUR,
                end_epoch_secs: DAY_START_UTC + 14 * HOUR,
                is_all_day: false,
                utc_offset_secs: None,
                kind: CalendarItemKind::Reminder { completed: false },
            },
        ],
        now,
    )
}

fn authorized_session() -> NotchSession<FakePlatform> {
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
    session
}

#[test]
fn disabled_calendar_never_initializes_eventkit_even_when_notch_expands() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    assert_eq!(
        session.machine().calendar().auth_status(),
        CalendarAuthStatus::Disabled
    );
    assert!(!session.machine().calendar().is_enabled());

    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::EscapePressed);
    session.dispatch(PlatformEvent::NotchClicked);

    assert!(
        !session.platform().commands().iter().any(|cmd| matches!(
            cmd,
            PlatformCommand::InitCalendar
                | PlatformCommand::RequestCalendarAccess
                | PlatformCommand::RefreshCalendar { .. }
                | PlatformCommand::RecheckCalendarAuth
        )),
        "disabled calendar must emit zero EventKit commands: {:?}",
        session.platform().commands()
    );
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn enabled_calendar_waits_for_first_expand_before_initializing_eventkit_once() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    assert!(session.machine().calendar().is_enabled());
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::InitCalendar),
        "EventKit must remain uninitialized while notch is closed"
    );

    session.dispatch(PlatformEvent::NotchClicked);
    assert_eq!(
        session
            .platform()
            .commands()
            .iter()
            .filter(|cmd| **cmd == PlatformCommand::InitCalendar)
            .count(),
        1
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::EscapePressed);
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::InitCalendar)
    );
}

#[test]
fn enabling_calendar_while_already_expanded_initializes_immediately() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::NotchClicked);
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    let commands = session.platform().commands();
    assert_eq!(commands[0], PlatformCommand::InitCalendar);
    assert!(
        matches!(&commands[1], PlatformCommand::SaveConfig(cfg) if cfg.calendar_enabled),
        "enabling Calendar must persist immediately: {commands:?}"
    );
}

#[test]
fn permission_flow_transitions_to_authorized_and_loads_one_current_week() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.platform_mut().clear_commands();

    let rev_before = session.machine().calendar().revision();
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::NotDetermined,
    ));
    assert_eq!(
        session.machine().calendar().auth_status(),
        CalendarAuthStatus::NotDetermined
    );
    assert!(session.machine().calendar().revision() > rev_before);
    assert!(session.platform().pending_timers().is_empty());

    session.dispatch(PlatformEvent::CalendarAccessRequested);
    let commands = session.platform().commands();
    assert_eq!(commands[0], PlatformCommand::RequestCalendarAccess);
    assert!(
        matches!(&commands[1], PlatformCommand::SaveConfig(cfg) if cfg.calendar_enabled),
        "granting is an enable intent and must persist: {commands:?}"
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::Today
        }]
    );
    session.platform_mut().clear_commands();

    // Snapshot delivered at 23:55:00 UTC -> schedules one 300s midnight rollover timer.
    let now = DAY_START_UTC + 23 * HOUR + 55 * MIN;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    assert_eq!(session.platform().pending_timers().len(), 1);
    let (_, delay) = session
        .platform()
        .pending_timer(TimerKind::CalendarMidnightRollover)
        .expect("midnight rollover timer scheduled");
    assert_eq!(delay, Duration::from_secs(300));
}

#[test]
fn select_day_changes_selection_and_revision_without_any_eventkit_query() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 10 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    session.platform_mut().clear_commands();
    let rev = session.machine().calendar().revision();
    assert_eq!(session.machine().calendar().selected_day(), 1);

    session.dispatch(PlatformEvent::SelectCalendarDay { index: 4 });
    assert_eq!(session.machine().calendar().selected_day(), 4);
    assert!(session.machine().calendar().revision() > rev);
    assert!(
        session.platform().commands().is_empty(),
        "browsing days must never re-query EventKit: {:?}",
        session.platform().commands()
    );
    assert_eq!(
        session.platform().pending_timers().len(),
        1,
        "the loaded week keeps exactly its one midnight timer"
    );
    assert_eq!(
        session.platform().pending_timers()[0].0,
        TimerKind::CalendarMidnightRollover
    );

    // Out-of-range and unchanged selections are inert.
    let rev = session.machine().calendar().revision();
    session.dispatch(PlatformEvent::SelectCalendarDay { index: 9 });
    session.dispatch(PlatformEvent::SelectCalendarDay { index: 4 });
    assert_eq!(session.machine().calendar().revision(), rev);
    assert_eq!(session.machine().calendar().selected_day(), 4);
}

#[test]
fn week_navigation_loads_one_week_and_keeps_the_selected_weekday() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 10 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    session.dispatch(PlatformEvent::SelectCalendarDay { index: 3 });
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: -1 });
    assert_eq!(session.machine().calendar().week_offset_weeks(), -1);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::Offset(-1)
        }]
    );
    assert_eq!(
        session.machine().calendar().selected_day(),
        3,
        "same weekday index stays selected while the requested week changes"
    );

    // A stale current-week response must not overwrite the requested previous week.
    let stale = sample_snapshot(now);
    let rev = session.machine().calendar().revision();
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: stale,
        now_epoch_secs: now,
    });
    assert_eq!(session.machine().calendar().revision(), rev);
    assert_eq!(session.machine().calendar().week_offset_weeks(), -1);

    // The matching response is accepted.
    let previous_week_now = now - 7 * 24 * HOUR;
    let previous = CalendarWeekSnapshot::new(
        -1,
        local_day_start_epoch_secs(previous_week_now, 0) + 24 * HOUR,
        week_bounds(WEEK_START_UTC - 7 * 24 * HOUR),
        Vec::new(),
        previous_week_now,
    );
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: previous,
        now_epoch_secs: previous_week_now,
    });
    assert!(session.machine().calendar().snapshot().is_some());
}

// REG-196: see docs/regressions.md
#[test]
fn the_default_open_only_accepts_the_week_containing_today() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 10 * HOUR;

    // A late answer for another week can never become the default view.
    let next_week = CalendarWeekSnapshot::new(
        1,
        local_day_start_epoch_secs(now, 0) + 24 * HOUR,
        week_bounds(WEEK_START_UTC + 7 * 24 * HOUR),
        Vec::new(),
        now,
    );
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: next_week,
        now_epoch_secs: now,
    });
    assert!(
        session.machine().calendar().snapshot().is_none(),
        "a week that does not contain today must not satisfy the default view"
    );

    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    assert_eq!(
        session
            .machine()
            .calendar()
            .snapshot()
            .map(CalendarWeekSnapshot::week_start_epoch_secs),
        Some(WEEK_START_UTC)
    );
}

// REG-196: see docs/regressions.md
#[test]
fn a_navigated_week_snaps_back_to_today_when_the_notch_collapses() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 10 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });

    // The user browses the next week and it loads.
    session.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: 1 });
    let next_week = CalendarWeekSnapshot::new(
        1,
        local_day_start_epoch_secs(now, 0) + 24 * HOUR,
        week_bounds(WEEK_START_UTC + 7 * 24 * HOUR),
        Vec::new(),
        now,
    );
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: next_week,
        now_epoch_secs: now,
    });
    assert_eq!(session.machine().calendar().week_offset_weeks(), 1);

    // Collapse and reopen. The navigated week is not the default view any more.
    session.dispatch(PlatformEvent::EscapePressed);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::NotchClicked);

    assert_eq!(
        session.machine().calendar().week_offset_weeks(),
        0,
        "a collapse must discard the navigated week"
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RefreshCalendar {
                week: CalendarWeekRequest::Today
            }),
        "reopening must ask for the current week: {:?}",
        session.platform().commands()
    );

    // Only the week containing today can satisfy the default view.
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    assert_eq!(
        session
            .machine()
            .calendar()
            .snapshot()
            .map(CalendarWeekSnapshot::week_start_epoch_secs),
        Some(WEEK_START_UTC),
        "the notch reopens on the week containing today"
    );
}

#[test]
fn today_returns_without_requery_when_current_week_is_loaded_but_requeries_otherwise() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 10 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    session.dispatch(PlatformEvent::SelectCalendarDay { index: 5 });
    session.platform_mut().clear_commands();

    // Current week is already loaded: Today is a pure selection change.
    session.dispatch(PlatformEvent::CalendarToday);
    assert_eq!(session.machine().calendar().selected_day(), 1);
    assert!(
        session.platform().commands().is_empty(),
        "Today must not re-query a loaded current week: {:?}",
        session.platform().commands()
    );

    // Browsing another week: Today asks for the current week once.
    session.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: 2 });
    let two_weeks_ahead = now + 14 * 24 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: CalendarWeekSnapshot::new(
            2,
            local_day_start_epoch_secs(two_weeks_ahead, 0) + 24 * HOUR,
            week_bounds(WEEK_START_UTC + 14 * 24 * HOUR),
            Vec::new(),
            two_weeks_ahead,
        ),
        now_epoch_secs: two_weeks_ahead,
    });
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::CalendarToday);
    assert_eq!(session.machine().calendar().week_offset_weeks(), 0);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::Today
        }]
    );
}

#[test]
fn midnight_rollover_refreshes_the_loaded_week_and_fences_stale_attempts() {
    let mut session = authorized_session();
    session.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: -1 });
    session.platform_mut().clear_commands();

    let now = DAY_START_UTC + 23 * HOUR + 55 * MIN - 7 * 24 * HOUR;
    let snapshot = sample_snapshot(now);
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot,
        now_epoch_secs: now,
    });
    let (stale_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::CalendarMidnightRollover)
        .expect("first midnight timer");

    let later = now + 2 * MIN;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(later),
        now_epoch_secs: later,
    });
    let (live_attempt, delay) = session
        .platform()
        .pending_timer(TimerKind::CalendarMidnightRollover)
        .expect("second midnight timer");
    assert_ne!(stale_attempt, live_attempt);
    assert_eq!(delay, Duration::from_secs(180));

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::CalendarMidnightRollover,
        attempt: stale_attempt,
    });
    assert!(session.platform().commands().is_empty());

    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::CalendarMidnightRollover)
        .expect("fire live midnight timer");
    session.dispatch(fired);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::WeekStart(WEEK_START_UTC - 7 * 24 * HOUR)
        }],
        "midnight refresh must pin the exact week the user is browsing"
    );
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn expanding_while_not_authorized_emits_a_lightweight_recheck_only_then() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::InitCalendar),
        "the first expand still initializes EventKit"
    );
    session.platform_mut().clear_commands();

    // A later expand while still awaiting the grant re-checks TCC cheaply.
    session.dispatch(PlatformEvent::EscapePressed);
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RecheckCalendarAuth),
        "every expand while not authorized must re-check the grant: {:?}",
        session.platform().commands()
    );
    assert_eq!(
        session
            .platform()
            .commands()
            .iter()
            .filter(|cmd| **cmd == PlatformCommand::RecheckCalendarAuth)
            .count(),
        1,
        "exactly one lightweight recheck per expand"
    );
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::InitCalendar),
        "re-checking must not re-initialize EventKit"
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::EscapePressed);
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RecheckCalendarAuth),
        "an authorized calendar must not re-check on expand: {:?}",
        session.platform().commands()
    );

    // Denied also re-checks so a change made in System Settings is picked up.
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Denied,
    ));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::EscapePressed);
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RecheckCalendarAuth)
    );
}

#[test]
fn store_change_while_not_determined_rechecks_and_then_loads_the_granted_week() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::NotDetermined,
    ));
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::CalendarStoreChanged);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RecheckCalendarAuth],
        "a store change while unauthorized must ask the host to re-check TCC"
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::Today
        }],
        "the grant discovered by the store change must load the week immediately"
    );
}

// REG-051: see docs/regressions.md
#[test]
fn a_stale_not_determined_read_never_downgrades_a_granted_calendar() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 10 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    let rev = session.machine().calendar().revision();
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::NotDetermined,
    ));

    assert_eq!(
        session.machine().calendar().auth_status(),
        CalendarAuthStatus::Authorized,
        "a passive status read must never regress an existing grant"
    );
    assert!(
        session.machine().calendar().snapshot().is_some(),
        "the loaded week must survive a stale re-check"
    );
    assert_eq!(session.machine().calendar().revision(), rev);
    assert!(session.platform().commands().is_empty());
    assert_eq!(
        session.platform().pending_timers().len(),
        1,
        "the midnight rollover stays scheduled"
    );
}

// REG-142: see docs/regressions.md
#[test]
fn every_store_change_and_expand_refetches_even_with_a_loaded_week() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 10 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    session.platform_mut().clear_commands();

    // A stored week must not swallow a store change: both notifications refetch, and the
    // worker coalesces bursts rather than latching the first one forever.
    session.dispatch(PlatformEvent::CalendarStoreChanged);
    session.dispatch(PlatformEvent::CalendarStoreChanged);
    let refreshes = session
        .platform()
        .commands()
        .iter()
        .filter(|cmd| {
            **cmd
                == PlatformCommand::RefreshCalendar {
                    week: CalendarWeekRequest::WeekStart(WEEK_START_UTC),
                }
        })
        .count();
    assert_eq!(
        refreshes, 2,
        "every store change must refetch the loaded week"
    );

    // The expand path must not wait for a missing snapshot either: a notification missed
    // while collapsed is recovered on the next hover.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::EscapePressed);
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RefreshCalendar {
                week: CalendarWeekRequest::Today,
            }),
        "expanding with a loaded week must re-query the store: {:?}",
        session.platform().commands()
    );
}

#[test]
fn store_change_notification_triggers_one_refresh_only_when_enabled_and_authorized() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::CalendarStoreChanged);
    assert!(session.platform().commands().is_empty());

    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::NotDetermined,
    ));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::CalendarStoreChanged);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RecheckCalendarAuth],
        "an unauthorized store change re-checks TCC instead of refreshing"
    );

    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::CalendarStoreChanged);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::Today
        }]
    );
}

#[test]
fn reminder_toggle_updates_optimistically_emits_command_and_rolls_back_on_failure() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 9 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    session.platform_mut().clear_commands();

    let rev_before_noop = session.machine().calendar().revision();
    session.dispatch(PlatformEvent::ToggleReminder {
        id: "ev-standup".into(),
    });
    assert_eq!(session.machine().calendar().revision(), rev_before_noop);
    assert!(session.platform().commands().is_empty());

    session.dispatch(PlatformEvent::ToggleReminder {
        id: "rem-ship".into(),
    });
    assert!(session.machine().calendar().revision() > rev_before_noop);
    assert!(
        session
            .machine()
            .calendar()
            .snapshot()
            .expect("snapshot present")
            .items_for_day(1)
            .iter()
            .find(|i| i.id == "rem-ship")
            .expect("reminder present")
            .is_completed()
    );
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::SetReminderCompleted {
            id: "rem-ship".into(),
            completed: true,
        }]
    );

    let rev_before_rollback = session.machine().calendar().revision();
    session.dispatch(PlatformEvent::CalendarReminderSaveFailed {
        id: "rem-ship".into(),
        reverted_completed: false,
    });
    assert!(session.machine().calendar().revision() > rev_before_rollback);
    assert!(
        !session
            .machine()
            .calendar()
            .snapshot()
            .expect("snapshot present")
            .items_for_day(1)
            .iter()
            .find(|i| i.id == "rem-ship")
            .expect("reminder present")
            .is_completed()
    );
}

#[test]
fn denied_permission_and_disabling_cancel_midnight_timer_and_shutdown_cleanly() {
    let mut session = authorized_session();
    let now = DAY_START_UTC + 12 * HOUR;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::CalendarMidnightRollover)
            .is_some()
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Denied,
    ));
    assert_eq!(
        session.machine().calendar().auth_status(),
        CalendarAuthStatus::Denied
    );
    assert!(session.machine().calendar().snapshot().is_none());
    assert!(session.platform().pending_timers().is_empty());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::CancelTimer {
                kind: TimerKind::CalendarMidnightRollover
            })
    );

    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(now),
        now_epoch_secs: now,
    });
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::SetCalendarEnabled(false));
    assert_eq!(
        session.machine().calendar().auth_status(),
        CalendarAuthStatus::Disabled
    );
    assert!(session.machine().calendar().snapshot().is_none());
    assert!(session.platform().pending_timers().is_empty());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::CancelTimer {
                kind: TimerKind::CalendarMidnightRollover
            })
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ShutdownCalendar)
    );
}

#[test]
fn persisted_calendar_enabled_config_stays_lazy_at_startup_and_updates_via_config_event() {
    let cfg = AppConfig {
        calendar_enabled: true,
        ..AppConfig::default()
    };
    let mut session =
        NotchSession::start_with_config(cfg.clone(), FakePlatform::new(vec![macbook_display()]));
    assert!(session.machine().calendar().is_enabled());
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::InitCalendar),
        "calendar_enabled=true in persisted config must still defer EventKit init until first show"
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::InitCalendar)
    );

    session.platform_mut().clear_commands();
    let disabled_cfg = AppConfig {
        calendar_enabled: false,
        ..cfg
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(disabled_cfg)));
    assert!(!session.machine().calendar().is_enabled());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ShutdownCalendar)
    );
}
