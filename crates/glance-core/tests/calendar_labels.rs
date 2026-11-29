//! Seam-2 domain tests for Calendar & Reminders values: labels, ordering, week buckets,
//! midnight scheduling and optimistic reminder state (#56).

use std::time::Duration;

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarState, CalendarWeekSnapshot, DAYS_PER_WEEK, duration_until_next_midnight,
    local_day_start_epoch_secs,
};

const WEEK_START: i64 = 1_795_392_000; // 2026-11-23 00:00 UTC, Monday
const TUE_START: i64 = WEEK_START + 86_400;
const HOUR: i64 = 3_600;

fn bounds() -> Vec<CalendarDayBounds> {
    ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"]
        .into_iter()
        .enumerate()
        .map(|(index, label)| CalendarDayBounds {
            start_epoch_secs: WEEK_START + index as i64 * 86_400,
            end_epoch_secs: WEEK_START + (index as i64 + 1) * 86_400,
            utc_offset_secs: 0,
            weekday_label: label.into(),
            date_label: format!("{}", 23 + index),
        })
        .collect()
}

fn event(id: &str, start: i64, end: i64) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "cal".into(),
        title: format!("Event {id}"),
        color: CalendarColor::DEFAULT_BLUE,
        start_epoch_secs: start,
        end_epoch_secs: end,
        is_all_day: false,
        kind: CalendarItemKind::Event,
        utc_offset_secs: None,
    }
}

fn reminder(id: &str, due: i64, completed: bool) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "rem".into(),
        title: format!("Reminder {id}"),
        color: CalendarColor::DEFAULT_ORANGE,
        start_epoch_secs: due,
        end_epoch_secs: due,
        is_all_day: false,
        kind: CalendarItemKind::Reminder { completed },
        utc_offset_secs: None,
    }
}

#[test]
fn colors_convert_to_the_rune_linear_surface() {
    assert_eq!(
        CalendarColor::DEFAULT_BLUE,
        CalendarColor::new(10, 132, 255)
    );
    assert_eq!(
        CalendarColor::new(255, 0, 51).to_rgba_f32(),
        [1.0, 0.0, 0.2, 1.0]
    );
}

#[test]
fn item_time_labels_use_the_item_offset_and_fall_back_to_the_bucket() {
    let mut item = event(
        "standup",
        TUE_START + 10 * HOUR,
        TUE_START + 10 * HOUR + 1_800,
    );
    assert_eq!(item.time_label(0), "10:00\u{2013}10:30");
    assert_eq!(item.start_time_label(0), "10:00");
    item.utc_offset_secs = Some(2 * HOUR as i32);
    assert_eq!(item.time_label(0), "12:00\u{2013}12:30");
    assert_eq!(item.start_time_label(0), "12:00");

    item.is_all_day = true;
    assert_eq!(item.time_label(0), "All day");
    assert_eq!(item.start_time_label(0), "All day");

    let due = reminder("ship", TUE_START + 14 * HOUR + 15 * 60, false);
    assert_eq!(due.time_label(0), "14:15");
    assert_eq!(due.start_time_label(0), "14:15");
    assert!(due.is_reminder());
    assert!(!due.is_event());
    assert!(!due.is_completed());
    assert!(!due.is_active_at(TUE_START + 14 * HOUR));

    let span = event("span", TUE_START + 10 * HOUR, TUE_START + 11 * HOUR);
    assert!(span.is_active_at(TUE_START + 10 * HOUR));
    assert!(span.is_active_at(TUE_START + 10 * HOUR + 59 * 60));
    assert!(!span.is_active_at(TUE_START + 11 * HOUR));
}

#[test]
fn midnight_math_is_never_zero_and_handles_exact_midnight() {
    assert_eq!(
        local_day_start_epoch_secs(TUE_START + 5 * HOUR, 0),
        TUE_START
    );
    assert_eq!(
        local_day_start_epoch_secs(TUE_START + 5 * HOUR, 2 * HOUR as i32),
        TUE_START - 7_200,
        "the local day began two hours before UTC midnight"
    );
    assert_eq!(
        duration_until_next_midnight(TUE_START + 23 * HOUR + 59 * 60, 0),
        Duration::from_secs(60)
    );
    assert_eq!(
        duration_until_next_midnight(TUE_START, 0),
        Duration::from_secs(86_400)
    );
}

#[test]
fn week_snapshot_buckets_events_reminders_and_orders_them() {
    let snapshot = CalendarWeekSnapshot::new(
        0,
        TUE_START + 86_400,
        bounds(),
        vec![
            event("late", TUE_START + 15 * HOUR, TUE_START + 16 * HOUR),
            event("early", TUE_START + 9 * HOUR, TUE_START + 10 * HOUR),
            reminder("overdue", WEEK_START - 3 * 86_400, false),
            reminder("due", TUE_START + 14 * HOUR, true),
        ],
        TUE_START + 10 * HOUR,
    );

    assert_eq!(snapshot.week_offset_weeks(), 0);
    assert_eq!(snapshot.week_start_epoch_secs(), WEEK_START);
    assert_eq!(snapshot.week_end_epoch_secs(), WEEK_START + 7 * 86_400);
    assert_eq!(snapshot.days().len(), DAYS_PER_WEEK);
    assert_eq!(snapshot.today_index(TUE_START + 10 * HOUR), Some(1));
    assert_eq!(snapshot.today_index(WEEK_START - 1), None);
    assert_eq!(snapshot.day(1).expect("tuesday").weekday_label(), "TUE");
    assert_eq!(snapshot.day(1).expect("tuesday").date_label(), "24");
    assert!(snapshot.day(9).is_none());
    assert!(snapshot.items_for_day(9).is_empty());

    let tuesday = snapshot.items_for_day(1);
    let ids: Vec<&str> = tuesday.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, vec!["overdue", "early", "due", "late"]);
    assert_eq!(snapshot.day(1).expect("tuesday").item_count(), 4);
    assert!(!snapshot.day(1).expect("tuesday").is_empty());
    assert_eq!(snapshot.day(1).expect("tuesday").truncated_items(), 0);
    assert_eq!(
        snapshot.day(1).expect("tuesday").start_epoch_secs(),
        TUE_START
    );
    assert_eq!(
        snapshot.day(1).expect("tuesday").end_epoch_secs(),
        TUE_START + 86_400
    );
    assert_eq!(snapshot.day(1).expect("tuesday").utc_offset_secs(), 0);
    assert_eq!(snapshot.day(1).expect("tuesday").items().len(), 4);
    assert!(snapshot.truncated_items() == 0);
    assert!(!snapshot.is_empty());
    assert!(snapshot.estimated_heap_bytes() > std::mem::size_of::<CalendarWeekSnapshot>());

    // The explicit DST-aware next midnight is preferred when it is in the future.
    assert_eq!(
        snapshot.duration_until_midnight(TUE_START + 23 * HOUR),
        Duration::from_secs(3_600)
    );
    // A snapshot without an explicit future midnight falls back to local fixed-offset math.
    let fallback =
        CalendarWeekSnapshot::new(0, TUE_START, bounds(), Vec::new(), TUE_START + 10 * HOUR);
    assert_eq!(
        fallback.duration_until_midnight(TUE_START + 23 * HOUR),
        Duration::from_secs(HOUR as u64)
    );
}

#[test]
fn an_empty_week_is_empty_and_a_busy_day_reports_truncation() {
    let empty = CalendarWeekSnapshot::new(0, WEEK_START + 86_400, bounds(), Vec::new(), WEEK_START);
    assert!(empty.is_empty());
    assert_eq!(empty.truncated_items(), 0);

    let busy_items: Vec<CalendarItem> = (0..120)
        .map(|index| {
            event(
                &format!("ev-{index}"),
                WEEK_START + 9 * HOUR + index,
                WEEK_START + 9 * HOUR + index + 60,
            )
        })
        .collect();
    let busy = CalendarWeekSnapshot::new(
        0,
        WEEK_START + 86_400,
        bounds(),
        busy_items,
        WEEK_START + 9 * HOUR,
    );
    let monday = busy.day(0).expect("monday");
    assert_eq!(monday.item_count(), 96, "MAX_ITEMS_PER_DAY");
    assert_eq!(busy.truncated_items(), 24);
    assert_eq!(monday.truncated_items(), 24);

    // Week ordering is stable even when titles/ids tie.
    let mut tie_a = event("a", WEEK_START + HOUR, WEEK_START + 2 * HOUR);
    tie_a.title = "Same".into();
    let mut tie_b = event("b", WEEK_START + HOUR, WEEK_START + 2 * HOUR);
    tie_b.title = "Same".into();
    let tied = CalendarWeekSnapshot::new(
        0,
        WEEK_START + 86_400,
        bounds(),
        vec![tie_b, tie_a],
        WEEK_START,
    );
    assert_eq!(tied.items_for_day(0)[0].id, "a");
}

#[test]
fn reminder_toggle_and_rollback_touch_every_copy_of_the_row() {
    let mut snapshot = CalendarWeekSnapshot::new(
        0,
        TUE_START + 86_400,
        bounds(),
        vec![reminder("due", TUE_START + 14 * HOUR, false)],
        TUE_START + 10 * HOUR,
    );
    assert_eq!(snapshot.toggle_reminder("due"), Some(true));
    assert!(snapshot.items_for_day(1)[0].is_completed());
    assert_eq!(snapshot.toggle_reminder("due"), Some(false));
    assert_eq!(snapshot.toggle_reminder("missing"), None);
    assert!(snapshot.set_reminder_completed("due", true));
    assert!(snapshot.items_for_day(1)[0].is_completed());
    assert!(!snapshot.set_reminder_completed("due", true), "no-op");
    assert!(!snapshot.set_reminder_completed("missing", true));
}

#[test]
fn calendar_state_scene_helpers_select_days_and_preserve_the_snapshot() {
    let disabled = CalendarState::disabled();
    assert!(!disabled.is_enabled());
    assert!(!disabled.is_initialized());
    assert_eq!(disabled.auth_status(), CalendarAuthStatus::Disabled);
    assert!(disabled.snapshot().is_none());

    let lazy = CalendarState::enabled_lazy();
    assert!(lazy.is_enabled());
    assert!(!lazy.is_initialized());
    assert_eq!(lazy.auth_status(), CalendarAuthStatus::NotDetermined);

    let mut state = CalendarState::enabled_lazy();
    let snapshot = CalendarWeekSnapshot::new(
        0,
        TUE_START + 86_400,
        bounds(),
        vec![reminder("due", TUE_START + 14 * HOUR, false)],
        TUE_START + 10 * HOUR,
    );
    let before = state.revision();
    state.set_for_scene(
        CalendarAuthStatus::Authorized,
        Some(snapshot),
        TUE_START + 10 * HOUR,
    );
    assert_eq!(state.auth_status(), CalendarAuthStatus::Authorized);
    assert!(state.is_initialized());
    assert_eq!(state.selected_day(), 1);
    assert_eq!(state.week_offset_weeks(), 0);
    assert_eq!(
        state.selected_day_bucket().map(|day| day.date_label()),
        Some("24")
    );
    assert!(state.revision() > before);
    assert!(!state.has_pending_timer());

    state.select_day_for_scene(4);
    assert_eq!(state.selected_day(), 4);
    state.select_day_for_scene(9);
    assert_eq!(
        state.selected_day(),
        6,
        "out-of-range selection clamps to Sunday"
    );
    state.select_day_for_scene(1);
    assert_eq!(state.selected_day(), 1);

    state.set_for_scene(CalendarAuthStatus::Denied, None, TUE_START);
    assert!(state.snapshot().is_none());
    assert!(state.selected_day_bucket().is_none());
    assert_eq!(state.selected_day(), 0);
}
