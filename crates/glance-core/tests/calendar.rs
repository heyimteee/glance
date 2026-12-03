use std::mem::size_of;
use std::time::Duration;

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekSnapshot, DAYS_PER_WEEK, MAX_ITEMS_PER_DAY, MAX_WEEK_HEAP_BYTES, MAX_WEEK_ITEMS,
    duration_until_next_midnight, local_day_start_epoch_secs,
};

// 2026-11-23 00:00:00 UTC (Monday)
const WEEK_START_UTC: i64 = 1_795_392_000;
const HOUR: i64 = 3_600;
const MIN: i64 = 60;

fn labels() -> Vec<(&'static str, &'static str)> {
    vec![
        ("MON", "23"),
        ("TUE", "24"),
        ("WED", "25"),
        ("THU", "26"),
        ("FRI", "27"),
        ("SAT", "28"),
        ("SUN", "29"),
    ]
}

fn week_bounds(week_start: i64, utc_offset_secs: i32) -> Vec<CalendarDayBounds> {
    labels()
        .into_iter()
        .enumerate()
        .map(|(index, (weekday, date))| CalendarDayBounds {
            start_epoch_secs: week_start + index as i64 * 24 * HOUR,
            end_epoch_secs: week_start + (index as i64 + 1) * 24 * HOUR,
            utc_offset_secs,
            weekday_label: weekday.into(),
            date_label: date.into(),
        })
        .collect()
}

fn event_at(id: &str, title: &str, start: i64, end: i64) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "cal-work".into(),
        title: title.into(),
        color: CalendarColor::DEFAULT_BLUE,
        start_epoch_secs: start,
        end_epoch_secs: end,
        is_all_day: false,
        utc_offset_secs: None,
        kind: CalendarItemKind::Event,
    }
}

fn all_day_event(id: &str, title: &str, start: i64, end: i64) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "cal-personal".into(),
        title: title.into(),
        color: CalendarColor::DEFAULT_GREEN,
        start_epoch_secs: start,
        end_epoch_secs: end,
        is_all_day: true,
        utc_offset_secs: None,
        kind: CalendarItemKind::Event,
    }
}

fn reminder_at(id: &str, title: &str, due: i64, completed: bool) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "rem-inbox".into(),
        title: title.into(),
        color: CalendarColor::DEFAULT_ORANGE,
        start_epoch_secs: due,
        end_epoch_secs: due,
        is_all_day: false,
        utc_offset_secs: None,
        kind: CalendarItemKind::Reminder { completed },
    }
}

fn snapshot(
    week_start: i64,
    offset: i32,
    now: i64,
    items: Vec<CalendarItem>,
) -> CalendarWeekSnapshot {
    let next_midnight = local_day_start_epoch_secs(now, offset) + 24 * HOUR;
    CalendarWeekSnapshot::new(
        0,
        next_midnight,
        week_bounds(week_start, offset),
        items,
        now,
    )
}

#[test]
fn week_snapshot_populates_seven_localized_day_buckets_with_today_marked() {
    let now = WEEK_START_UTC + 24 * HOUR + 10 * HOUR; // Tuesday 10:00 UTC
    let snap = snapshot(
        WEEK_START_UTC,
        0,
        now,
        vec![
            event_at(
                "ev-tue",
                "Engineering Standup",
                WEEK_START_UTC + 24 * HOUR + 10 * HOUR,
                WEEK_START_UTC + 24 * HOUR + 10 * HOUR + 30 * MIN,
            ),
            event_at(
                "ev-mon",
                "Monday Review",
                WEEK_START_UTC + 9 * HOUR,
                WEEK_START_UTC + 10 * HOUR,
            ),
            reminder_at(
                "rem-tue",
                "Send status",
                WEEK_START_UTC + 24 * HOUR + 14 * HOUR,
                false,
            ),
        ],
    );

    assert_eq!(snap.days().len(), DAYS_PER_WEEK);
    assert_eq!(snap.today_index(now), Some(1));
    assert_eq!(snap.today_index(WEEK_START_UTC + 7 * 24 * HOUR), None);
    assert_eq!(snap.days()[0].weekday_label(), "MON");
    assert_eq!(snap.days()[0].date_label(), "23");
    assert_eq!(snap.days()[6].weekday_label(), "SUN");
    assert_eq!(snap.days()[6].date_label(), "29");
    assert_eq!(snap.day(1).expect("tuesday").items().len(), 2);
    assert_eq!(snap.items_for_day(0)[0].title, "Monday Review");
    assert_eq!(snap.week_start_epoch_secs(), WEEK_START_UTC);
    assert_eq!(snap.week_end_epoch_secs(), WEEK_START_UTC + 7 * 24 * HOUR);
    assert_eq!(snap.truncated_items(), 0);
}

#[test]
fn events_are_grouped_by_every_overlapping_day_and_sorted_canonically() {
    let now = WEEK_START_UTC + 24 * HOUR + 10 * HOUR;
    let snap = snapshot(
        WEEK_START_UTC,
        0,
        now,
        vec![
            event_at(
                "ev-late",
                "Design Review",
                WEEK_START_UTC + 24 * HOUR + 14 * HOUR,
                WEEK_START_UTC + 24 * HOUR + 15 * HOUR,
            ),
            event_at(
                "ev-early",
                "Coffee Sync",
                WEEK_START_UTC + 24 * HOUR + 9 * HOUR,
                WEEK_START_UTC + 24 * HOUR + 9 * HOUR + 30 * MIN,
            ),
            all_day_event(
                "ev-offsite",
                "Team Offsite",
                WEEK_START_UTC + 24 * HOUR,
                WEEK_START_UTC + 49 * HOUR,
            ),
        ],
    );

    let tuesday: Vec<&str> = snap
        .items_for_day(1)
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    assert_eq!(tuesday, vec!["ev-offsite", "ev-early", "ev-late"]);

    // The all-day event continues into Wednesday and stays visible there.
    let wednesday: Vec<&str> = snap
        .items_for_day(2)
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    assert_eq!(wednesday, vec!["ev-offsite"]);
}

#[test]
fn reminders_group_by_due_day_and_overdue_or_undated_land_on_today() {
    let now = WEEK_START_UTC + 2 * 24 * HOUR + 10 * HOUR; // Wednesday
    let snap = snapshot(
        WEEK_START_UTC,
        0,
        now,
        vec![
            reminder_at(
                "rem-overdue",
                "Old follow-up",
                WEEK_START_UTC - 3 * 24 * HOUR,
                false,
            ),
            reminder_at(
                "rem-undated",
                "Someday idea",
                local_day_start_epoch_secs(now, 0),
                true,
            ),
            reminder_at(
                "rem-friday",
                "Ship release",
                WEEK_START_UTC + 4 * 24 * HOUR + 9 * HOUR,
                false,
            ),
            reminder_at(
                "rem-next-week",
                "Far future",
                WEEK_START_UTC + 8 * 24 * HOUR,
                false,
            ),
        ],
    );

    let wednesday: Vec<&str> = snap
        .items_for_day(2)
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    assert_eq!(wednesday, vec!["rem-overdue", "rem-undated"]);
    assert_eq!(snap.items_for_day(4)[0].id, "rem-friday");
    assert!(
        snap.days()
            .iter()
            .all(|day| day.items().iter().all(|item| item.id != "rem-next-week")),
        "reminders due after the loaded week must not leak into it"
    );
}

#[test]
fn time_labels_format_compact_ranges_and_prefer_the_items_own_dst_offset() {
    let ev = event_at(
        "ev-1",
        "Standup",
        WEEK_START_UTC + 10 * HOUR,
        WEEK_START_UTC + 10 * HOUR + 30 * MIN,
    );
    let allday = all_day_event(
        "ev-all",
        "Holiday",
        WEEK_START_UTC,
        WEEK_START_UTC + 24 * HOUR,
    );
    let rem = reminder_at(
        "rem-1",
        "File taxes",
        WEEK_START_UTC + 14 * HOUR + 15 * MIN,
        false,
    );

    assert_eq!(ev.time_label(0), "10:00\u{2013}10:30");
    assert_eq!(allday.time_label(0), "All day");
    assert_eq!(rem.time_label(0), "14:15");
    assert_eq!(ev.time_label(-8 * HOUR as i32), "02:00\u{2013}02:30");
    assert_eq!(rem.time_label(-8 * HOUR as i32), "06:15");
    assert_eq!(ev.time_label(7 * HOUR as i32), "17:00\u{2013}17:30");

    // The agenda uses a start-only label so the fixed 44 pt column never spills.
    assert_eq!(ev.start_time_label(0), "10:00");
    assert_eq!(allday.start_time_label(0), "All day");
    assert_eq!(rem.start_time_label(0), "14:15");
    assert_eq!(ev.start_time_label(-8 * HOUR as i32), "02:00");
    assert_eq!(rem.start_time_label(-8 * HOUR as i32), "06:15");

    // On a spring-forward day the bucket starts at -8 but a 10:00 UTC event is already -7.
    let mut dst_event = ev.clone();
    dst_event.utc_offset_secs = Some(-7 * HOUR as i32);
    assert_eq!(dst_event.time_label(-8 * HOUR as i32), "03:00\u{2013}03:30");
}

#[test]
fn dst_week_uses_explicit_calendar_boundaries_and_per_day_offsets() {
    // A 23-hour spring-forward Sunday and a 25-hour fall-back Sunday are both represented by
    // explicit NSCalendar-derived bounds; core must not assume a fixed 86_400-second day.
    let mut days = week_bounds(WEEK_START_UTC, 0);
    days[6].end_epoch_secs = days[6].start_epoch_secs + 23 * HOUR;
    let week_end = days[6].end_epoch_secs;
    let sunday_start = days[6].start_epoch_secs;
    let now = sunday_start + 22 * HOUR;

    let snap = CalendarWeekSnapshot::new(
        0,
        week_end,
        days,
        vec![
            event_at(
                "ev-sunday-late",
                "Late Sunday",
                sunday_start + 22 * HOUR,
                sunday_start + 22 * HOUR + 30 * MIN,
            ),
            event_at(
                "ev-monday-next",
                "Next Monday",
                week_end + 30 * MIN,
                week_end + HOUR,
            ),
        ],
        now,
    );

    assert_eq!(snap.today_index(now), Some(6));
    assert_eq!(snap.items_for_day(6).len(), 1);
    assert_eq!(snap.items_for_day(6)[0].id, "ev-sunday-late");
    assert!(
        snap.days()
            .iter()
            .all(|day| day.items().iter().all(|item| item.id != "ev-monday-next")),
        "an event after the DST-shortened week end must not appear"
    );
    assert_eq!(
        snap.duration_until_midnight(now),
        Duration::from_secs(HOUR as u64)
    );

    // The fall-back 25-hour day still ends exactly at its explicit next midnight.
    let mut fall_back = week_bounds(WEEK_START_UTC, 0);
    fall_back[6].end_epoch_secs = fall_back[6].start_epoch_secs + 25 * HOUR;
    let fall_back_start = fall_back[6].start_epoch_secs;
    let fall_back_end = fall_back[6].end_epoch_secs;
    let fall_back_snap = CalendarWeekSnapshot::new(
        0,
        fall_back_end,
        fall_back,
        Vec::new(),
        fall_back_start + 24 * HOUR,
    );
    assert_eq!(
        fall_back_snap.duration_until_midnight(fall_back_start + 23 * HOUR),
        Duration::from_secs(2 * HOUR as u64)
    );
}

#[test]
fn non_local_offsets_keep_items_on_their_local_day() {
    // UTC+13: 2026-11-24 00:30 UTC is already 13:30 on Tuesday 24 November locally.
    let offset = 13 * HOUR as i32;
    let local_week_start = WEEK_START_UTC - offset as i64;
    let now = WEEK_START_UTC + 24 * HOUR + 30 * MIN;
    let snap = snapshot(
        local_week_start,
        offset,
        now,
        vec![
            event_at("ev-local-tue", "Local Tuesday", now, now + 30 * MIN),
            // 23:30 UTC Monday is 12:30 Tuesday at UTC+13.
            event_at(
                "ev-shifted",
                "Shifted",
                WEEK_START_UTC + 23 * HOUR + 30 * MIN,
                WEEK_START_UTC + 23 * HOUR + 45 * MIN,
            ),
        ],
    );

    assert_eq!(snap.today_index(now), Some(1));
    let tuesday: Vec<&str> = snap
        .items_for_day(1)
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    assert_eq!(tuesday, vec!["ev-shifted", "ev-local-tue"]);
}

#[test]
fn week_item_caps_are_enforced_per_day_and_per_week_with_reported_truncation() {
    let now = WEEK_START_UTC + 10 * HOUR;
    let mut items = Vec::new();
    for day in 0..7 {
        for index in 0..(MAX_ITEMS_PER_DAY + 40) {
            let start = WEEK_START_UTC + day as i64 * 24 * HOUR + index as i64 * MIN;
            items.push(event_at(
                &format!("ev-{day}-{index}"),
                "Busy",
                start,
                start + 30 * MIN,
            ));
        }
    }

    let snap = snapshot(WEEK_START_UTC, 0, now, items);
    let total: usize = snap.days().iter().map(|day| day.items().len()).sum();
    assert!(total <= MAX_WEEK_ITEMS);
    for day in snap.days() {
        assert!(
            day.items().len() <= MAX_ITEMS_PER_DAY,
            "day bucket exceeded its item cap"
        );
    }
    assert!(
        snap.truncated_items() > 0,
        "a capped week must report how many rows were dropped"
    );
}

#[test]
fn week_byte_cap_drops_oversized_titles_and_reports_truncation() {
    let now = WEEK_START_UTC + 10 * HOUR;
    let huge = "x".repeat(MAX_WEEK_HEAP_BYTES / 4);
    let items: Vec<CalendarItem> = (0..16)
        .map(|index| {
            event_at(
                &format!("ev-huge-{index}"),
                &huge,
                WEEK_START_UTC + index as i64 * MIN,
                WEEK_START_UTC + index as i64 * MIN + 30,
            )
        })
        .collect();

    let snap = snapshot(WEEK_START_UTC, 0, now, items);
    assert!(
        snap.estimated_heap_bytes() <= MAX_WEEK_HEAP_BYTES,
        "week heap {} exceeded cap {}",
        snap.estimated_heap_bytes(),
        MAX_WEEK_HEAP_BYTES
    );
    assert!(snap.truncated_items() > 0);
}

#[test]
fn toggle_and_rollback_reminders_across_the_loaded_week() {
    let now = WEEK_START_UTC + 10 * HOUR;
    let mut snap = snapshot(
        WEEK_START_UTC,
        0,
        now,
        vec![
            event_at(
                "ev-1",
                "Standup",
                WEEK_START_UTC + 10 * HOUR,
                WEEK_START_UTC + 10 * HOUR + 30 * MIN,
            ),
            reminder_at(
                "rem-1",
                "Pay invoice",
                WEEK_START_UTC + 24 * HOUR + 11 * HOUR,
                false,
            ),
        ],
    );

    assert_eq!(snap.toggle_reminder("ev-1"), None);
    assert_eq!(snap.toggle_reminder("missing"), None);
    assert_eq!(snap.toggle_reminder("rem-1"), Some(true));
    assert!(snap.items_for_day(1)[0].is_completed());

    assert_eq!(snap.toggle_reminder("rem-1"), Some(false));
    assert!(snap.set_reminder_completed("rem-1", true));
    assert!(!snap.set_reminder_completed("rem-1", true));
    assert!(!snap.set_reminder_completed("ev-1", true));
}

#[test]
fn week_snapshot_footprint_stays_bounded_for_a_typical_week() {
    assert_eq!(CalendarAuthStatus::default(), CalendarAuthStatus::Disabled);
    assert!(
        size_of::<CalendarItem>() <= 128,
        "CalendarItem stack size bloated to {} bytes",
        size_of::<CalendarItem>()
    );

    let items: Vec<CalendarItem> = (0..10)
        .map(|i| {
            if i % 3 == 0 {
                reminder_at(
                    &format!("rem-{i}"),
                    &format!("Follow up on task #{i}"),
                    WEEK_START_UTC + i as i64 * 24 * HOUR + 9 * HOUR,
                    false,
                )
            } else {
                event_at(
                    &format!("ev-{i}"),
                    &format!("Engineering sync #{i}"),
                    WEEK_START_UTC + i as i64 * 24 * HOUR + 9 * HOUR,
                    WEEK_START_UTC + i as i64 * 24 * HOUR + 9 * HOUR + 30 * MIN,
                )
            }
        })
        .collect();

    let snap = snapshot(WEEK_START_UTC, 0, WEEK_START_UTC + 8 * HOUR, items);
    let total_bytes = size_of::<CalendarWeekSnapshot>() + snap.estimated_heap_bytes();
    assert!(
        total_bytes < 8 * 1024,
        "10-item week snapshot exceeded 8 KB budget: {total_bytes} bytes"
    );
}

#[test]
fn midnight_rollover_helper_still_handles_offsets_and_exact_midnight() {
    assert_eq!(
        duration_until_next_midnight(WEEK_START_UTC + 23 * HOUR + 59 * MIN, 0),
        Duration::from_secs(60)
    );
    assert_eq!(
        duration_until_next_midnight(WEEK_START_UTC, 0),
        Duration::from_secs(86_400)
    );
    let pst = -8 * 3_600;
    assert_eq!(
        local_day_start_epoch_secs(WEEK_START_UTC + 10 * HOUR, pst),
        WEEK_START_UTC + 8 * HOUR
    );
}

// REG-134: see docs/regressions.md
#[test]
fn truncation_is_attributed_to_the_day_it_affects_and_complete_days_stay_zero() {
    let now = WEEK_START_UTC + 10 * HOUR;
    let tuesday = WEEK_START_UTC + 24 * HOUR;
    let friday = WEEK_START_UTC + 4 * 24 * HOUR;
    let mut items = Vec::new();
    for index in 0..(MAX_ITEMS_PER_DAY + 4) {
        let start = tuesday + index as i64 * MIN;
        items.push(event_at(
            &format!("ev-tue-{index}"),
            "Busy Tuesday",
            start,
            start + 30 * MIN,
        ));
    }
    items.push(event_at(
        "ev-fri-complete",
        "Friday Retro",
        friday + 15 * HOUR,
        friday + 16 * HOUR,
    ));

    let snap = snapshot(WEEK_START_UTC, 0, now, items);
    let tuesday_bucket = snap.day(1).expect("tuesday bucket");
    let friday_bucket = snap.day(4).expect("friday bucket");
    let monday_bucket = snap.day(0).expect("monday bucket");

    assert_eq!(tuesday_bucket.item_count(), MAX_ITEMS_PER_DAY);
    assert_eq!(
        tuesday_bucket.truncated_items(),
        4,
        "the busy day must report exactly the rows dropped from that day"
    );
    assert_eq!(
        friday_bucket.truncated_items(),
        0,
        "a complete day must never inherit another day's truncation"
    );
    assert_eq!(monday_bucket.truncated_items(), 0);
    assert_eq!(snap.truncated_items(), 4, "week total stays for the gate");
    let per_day_total: u32 = snap
        .days()
        .iter()
        .map(glance_core::calendar::CalendarDayBucket::truncated_items)
        .sum();
    assert_eq!(per_day_total, snap.truncated_items());

    let empty = snapshot(WEEK_START_UTC, 0, now, Vec::new());
    assert!(empty.days().iter().all(|day| day.truncated_items() == 0));
    assert_eq!(empty.truncated_items(), 0);
}
