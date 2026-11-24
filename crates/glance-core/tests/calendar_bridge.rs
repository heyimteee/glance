use std::time::Duration;

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDaySnapshot, CalendarItem, CalendarItemKind,
};
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};

// 2026-11-24 00:00:00 UTC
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

fn sample_snapshot(now_offset: i64) -> CalendarDaySnapshot {
    CalendarDaySnapshot::from_epoch_and_offset(
        DAY_START_UTC + now_offset,
        0,
        vec![
            CalendarItem {
                id: "ev-standup".into(),
                calendar_id: "cal-work".into(),
                title: "Morning Standup".into(),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: DAY_START_UTC + 10 * HOUR,
                end_epoch_secs: DAY_START_UTC + 10 * HOUR + 30 * MIN,
                is_all_day: false,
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
                kind: CalendarItemKind::Reminder { completed: false },
            },
        ],
    )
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

    // Expanding and collapsing while disabled must never touch EventKit or schedule timers.
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::EscapePressed);
    session.dispatch(PlatformEvent::NotchClicked);

    assert!(
        !session.platform().commands().iter().any(|cmd| matches!(
            cmd,
            PlatformCommand::InitCalendar
                | PlatformCommand::RequestCalendarAccess
                | PlatformCommand::RefreshCalendar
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

    // Enabling while closed incurs zero startup EventKit initialization cost.
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    assert!(session.machine().calendar().is_enabled());
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::InitCalendar),
        "EventKit must remain uninitialized while notch is closed"
    );

    // First expand lazily initializes Calendar exactly once.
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

    // Subsequent collapse & expand cycles must not re-initialize EventKit.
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
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::InitCalendar]
    );
}

#[test]
fn permission_flow_transitions_to_authorized_refreshes_and_schedules_single_midnight_rollover() {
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

    // User clicks "Allow Access"
    session.dispatch(PlatformEvent::CalendarAccessRequested);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RequestCalendarAccess]
    );
    session.platform_mut().clear_commands();

    // macOS grants access -> triggers immediate single snapshot load
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    assert_eq!(
        session.machine().calendar().auth_status(),
        CalendarAuthStatus::Authorized
    );
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar]
    );
    session.platform_mut().clear_commands();

    // Snapshot delivered at 23:55:00 UTC -> schedules single 300s midnight rollover timer
    let now = DAY_START_UTC + 23 * HOUR + 55 * MIN;
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(23 * HOUR + 55 * MIN),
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
fn midnight_rollover_refreshes_calendar_and_fences_stale_attempts() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));

    // Snapshot #1 at 23:55 -> attempt 1
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(23 * HOUR + 55 * MIN),
        now_epoch_secs: DAY_START_UTC + 23 * HOUR + 55 * MIN,
    });
    let (stale_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::CalendarMidnightRollover)
        .expect("first midnight timer");

    // Snapshot #2 at 23:57 -> replaces with attempt 2
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(23 * HOUR + 57 * MIN),
        now_epoch_secs: DAY_START_UTC + 23 * HOUR + 57 * MIN,
    });
    let (live_attempt, delay) = session
        .platform()
        .pending_timer(TimerKind::CalendarMidnightRollover)
        .expect("second midnight timer");
    assert_ne!(stale_attempt, live_attempt);
    assert_eq!(delay, Duration::from_secs(180));

    // Late stale timer firing is rejected by attempt fence.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::CalendarMidnightRollover,
        attempt: stale_attempt,
    });
    assert!(session.platform().commands().is_empty());

    // Live midnight rollover fires -> emits RefreshCalendar with zero leftover timers until next snapshot.
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::CalendarMidnightRollover)
        .expect("fire live midnight timer");
    session.dispatch(fired);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar]
    );
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn store_change_notification_triggers_refresh_only_when_enabled_and_authorized() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    // Ignored when disabled
    session.dispatch(PlatformEvent::CalendarStoreChanged);
    assert!(session.platform().commands().is_empty());

    // Ignored when enabled but NotDetermined / Denied
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::NotDetermined,
    ));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::CalendarStoreChanged);
    assert!(session.platform().commands().is_empty());

    // Triggers RefreshCalendar when Authorized
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::CalendarStoreChanged);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::RefreshCalendar]
    );
}

#[test]
fn reminder_toggle_updates_optimistically_emits_command_and_rolls_back_on_failure() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(9 * HOUR),
        now_epoch_secs: DAY_START_UTC + 9 * HOUR,
    });
    session.platform_mut().clear_commands();

    // Toggling an Event ID is a no-op.
    let rev_before_noop = session.machine().calendar().revision();
    session.dispatch(PlatformEvent::ToggleReminder {
        id: "ev-standup".into(),
    });
    assert_eq!(session.machine().calendar().revision(), rev_before_noop);
    assert!(session.platform().commands().is_empty());

    // Toggling a Reminder flips optimistically and emits SetReminderCompleted.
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
            .items()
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

    // Save failure rolls back completion state cleanly and bumps revision.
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
            .items()
            .iter()
            .find(|i| i.id == "rem-ship")
            .expect("reminder present")
            .is_completed()
    );
}

#[test]
fn denied_permission_and_disabling_cancel_midnight_timer_and_shutdown_cleanly() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(12 * HOUR),
        now_epoch_secs: DAY_START_UTC + 12 * HOUR,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::CalendarMidnightRollover)
            .is_some()
    );

    // Revoking permission cancels midnight timer and drops cached snapshot.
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

    // Re-authorize, populate, then disable -> shuts down EventKit adapter and cancels timer.
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_snapshot(12 * HOUR),
        now_epoch_secs: DAY_START_UTC + 12 * HOUR,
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

    // Disabling via Settings ConfigUpdated shuts down EventKit cleanly and persists config.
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
