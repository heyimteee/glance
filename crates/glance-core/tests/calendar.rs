use std::mem::size_of;
use std::time::Duration;

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDaySnapshot, CalendarItem, CalendarItemKind,
    duration_until_next_midnight, local_day_start_epoch_secs,
};

// 2026-11-24 00:00:00 UTC
const DAY_START_UTC: i64 = 1_795_478_400;
const HOUR: i64 = 3_600;
const MIN: i64 = 60;

fn event(id: &str, title: &str, start_offset: i64, end_offset: i64) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "cal-work".into(),
        title: title.into(),
        color: CalendarColor::DEFAULT_BLUE,
        start_epoch_secs: DAY_START_UTC + start_offset,
        end_epoch_secs: DAY_START_UTC + end_offset,
        is_all_day: false,
        kind: CalendarItemKind::Event,
    }
}

fn all_day_event(id: &str, title: &str) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "cal-personal".into(),
        title: title.into(),
        color: CalendarColor::DEFAULT_GREEN,
        start_epoch_secs: DAY_START_UTC,
        end_epoch_secs: DAY_START_UTC + 24 * HOUR,
        is_all_day: true,
        kind: CalendarItemKind::Event,
    }
}

fn reminder(id: &str, title: &str, due_offset: i64, completed: bool) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "rem-inbox".into(),
        title: title.into(),
        color: CalendarColor::DEFAULT_ORANGE,
        start_epoch_secs: DAY_START_UTC + due_offset,
        end_epoch_secs: DAY_START_UTC + due_offset,
        is_all_day: false,
        kind: CalendarItemKind::Reminder { completed },
    }
}

#[test]
fn snapshot_sorts_all_day_first_then_chronologically_with_deterministic_tiebreakers() {
    let items = vec![
        event("ev-late", "Design Review", 14 * HOUR, 15 * HOUR),
        reminder("rem-10", "Send status update", 10 * HOUR, false),
        event("ev-10", "Daily Standup", 10 * HOUR, 10 * HOUR + 30 * MIN),
        all_day_event("ev-allday-b", "Team Offsite"),
        all_day_event("ev-allday-a", "Company Holiday"),
        event("ev-early", "Coffee Sync", 9 * HOUR, 9 * HOUR + 30 * MIN),
    ];

    let snap = CalendarDaySnapshot::from_epoch_and_offset(DAY_START_UTC + 8 * HOUR, 0, items);
    let ids: Vec<&str> = snap.items().iter().map(|i| i.id.as_str()).collect();

    assert_eq!(
        ids,
        vec![
            "ev-allday-a", // All-day sorted alphabetically when same start
            "ev-allday-b",
            "ev-early", // 09:00
            "ev-10",    // 10:00 event before 10:00 reminder
            "rem-10",   // 10:00 reminder
            "ev-late",  // 14:00
        ]
    );
}

#[test]
fn upcoming_items_excludes_ended_timed_events_but_keeps_active_future_all_day_and_reminders() {
    let items = vec![
        all_day_event("ev-allday", "Release Day"),
        event("ev-past", "Early Breakfast", 8 * HOUR, 9 * HOUR),
        event("ev-active", "Architecture Sync", 10 * HOUR, 11 * HOUR),
        reminder("rem-overdue", "Review PR #9", 9 * HOUR + 30 * MIN, false),
        event(
            "ev-future",
            "1:1 with Alex",
            13 * HOUR,
            13 * HOUR + 30 * MIN,
        ),
        reminder("rem-done", "Shipped Task", 12 * HOUR, true),
    ];

    let snap = CalendarDaySnapshot::from_epoch_and_offset(DAY_START_UTC + 10 * HOUR, 0, items);
    let now = DAY_START_UTC + 10 * HOUR + 15 * MIN;
    let visible: Vec<&str> = snap
        .upcoming_items(now)
        .map(|item| item.id.as_str())
        .collect();

    assert_eq!(
        visible,
        vec![
            "ev-allday",
            "rem-overdue",
            "ev-active",
            "rem-done",
            "ev-future",
        ]
    );
    assert!(
        snap.items()
            .iter()
            .find(|i| i.id == "ev-active")
            .expect("active event present")
            .is_active_at(now)
    );
    assert!(
        !snap
            .items()
            .iter()
            .find(|i| i.id == "ev-future")
            .expect("future event present")
            .is_active_at(now)
    );
}

#[test]
fn toggle_reminder_flips_completion_and_ignores_events_or_unknown_ids() {
    let mut snap = CalendarDaySnapshot::from_epoch_and_offset(
        DAY_START_UTC + 9 * HOUR,
        0,
        vec![
            event("ev-1", "Standup", 10 * HOUR, 10 * HOUR + 30 * MIN),
            reminder("rem-1", "Pay invoice", 11 * HOUR, false),
        ],
    );

    assert_eq!(snap.toggle_reminder("ev-1"), None);
    assert_eq!(snap.toggle_reminder("missing"), None);

    assert_eq!(snap.toggle_reminder("rem-1"), Some(true));
    assert!(
        snap.items()
            .iter()
            .find(|i| i.id == "rem-1")
            .expect("reminder exists")
            .is_completed()
    );

    assert_eq!(snap.toggle_reminder("rem-1"), Some(false));
    assert!(
        !snap
            .items()
            .iter()
            .find(|i| i.id == "rem-1")
            .expect("reminder exists")
            .is_completed()
    );

    assert!(snap.set_reminder_completed("rem-1", true));
    assert!(!snap.set_reminder_completed("rem-1", true)); // idempotent
    assert!(!snap.set_reminder_completed("ev-1", true)); // events cannot be completed
}

#[test]
fn time_labels_format_compact_24h_ranges_and_all_day_with_timezone_offset() {
    let ev = event("ev-1", "Standup", 10 * HOUR, 10 * HOUR + 30 * MIN);
    let allday = all_day_event("ev-all", "Holiday");
    let rem = reminder("rem-1", "File taxes", 14 * HOUR + 15 * MIN, false);

    // UTC (0)
    assert_eq!(ev.time_label(0), "10:00–10:30");
    assert_eq!(allday.time_label(0), "All day");
    assert_eq!(rem.time_label(0), "14:15");

    // UTC-8 (PST = -28_800s): 10:00 UTC -> 02:00 local, 14:15 UTC -> 06:15 local
    assert_eq!(ev.time_label(-8 * HOUR as i32), "02:00–02:30");
    assert_eq!(rem.time_label(-8 * HOUR as i32), "06:15");

    // UTC+7 (ICT = +25_200s): 10:00 UTC -> 17:00 local
    assert_eq!(ev.time_label(7 * HOUR as i32), "17:00–17:30");
}

#[test]
fn midnight_rollover_math_handles_utc_positive_negative_offsets_exact_midnight_and_dst() {
    // 23:59:00 UTC -> 60s until midnight
    assert_eq!(
        duration_until_next_midnight(DAY_START_UTC + 23 * HOUR + 59 * MIN, 0),
        Duration::from_secs(60)
    );
    // Exact 00:00:00 UTC -> full 24h (never 0s spin!)
    assert_eq!(
        duration_until_next_midnight(DAY_START_UTC, 0),
        Duration::from_secs(86_400)
    );
    // PST (-8h): 07:59:30 UTC is 23:59:30 PST -> 30s until local midnight
    let pst = -8 * 3_600;
    assert_eq!(
        duration_until_next_midnight(DAY_START_UTC + 7 * HOUR + 59 * MIN + 30, pst),
        Duration::from_secs(30)
    );
    assert_eq!(
        local_day_start_epoch_secs(DAY_START_UTC + 10 * HOUR, pst),
        DAY_START_UTC + 8 * HOUR
    );
    // ICT (+7h): 16:58:00 UTC is 23:58:00 ICT -> 120s until local midnight
    let ict = 7 * 3_600;
    assert_eq!(
        duration_until_next_midnight(DAY_START_UTC + 16 * HOUR + 58 * MIN, ict),
        Duration::from_secs(120)
    );

    // Explicit DST 23-hour spring-forward day from NSCalendar overrides fixed 24h math.
    let dst_snap =
        CalendarDaySnapshot::new(DAY_START_UTC, DAY_START_UTC + 23 * HOUR, 0, Vec::new());
    assert_eq!(
        dst_snap.duration_until_midnight(DAY_START_UTC + 22 * HOUR),
        Duration::from_secs(3_600)
    );
}

#[test]
fn calendar_snapshot_footprint_stays_well_under_2kb_for_typical_day() {
    assert_eq!(CalendarAuthStatus::default(), CalendarAuthStatus::Disabled);
    assert!(
        size_of::<CalendarItem>() <= 128,
        "CalendarItem stack size bloated to {} bytes",
        size_of::<CalendarItem>()
    );

    let items: Vec<CalendarItem> = (0..10)
        .map(|i| {
            if i % 3 == 0 {
                reminder(
                    &format!("rem-{i}"),
                    &format!("Follow up on task #{i}"),
                    (9 + i) * HOUR,
                    false,
                )
            } else {
                event(
                    &format!("ev-{i}"),
                    &format!("Engineering sync #{i}"),
                    (9 + i) * HOUR,
                    (9 + i) * HOUR + 30 * MIN,
                )
            }
        })
        .collect();

    let snap = CalendarDaySnapshot::from_epoch_and_offset(DAY_START_UTC + 8 * HOUR, 0, items);
    let total_bytes = size_of::<CalendarDaySnapshot>() + snap.estimated_heap_bytes();
    assert!(
        total_bytes < 2048,
        "10-item day snapshot exceeded 2 KB budget: {total_bytes} bytes"
    );
}
