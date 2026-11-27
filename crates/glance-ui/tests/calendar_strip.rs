use std::sync::{Arc, Mutex};

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekSnapshot, DAYS_PER_WEEK, MAX_ITEMS_PER_DAY, local_day_start_epoch_secs,
};
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::calendar_strip::{
    KEY_CALENDAR_CARD, KEY_CALENDAR_COUNT, KEY_CALENDAR_DAY_SELECTED, KEY_CALENDAR_DENIED,
    KEY_CALENDAR_EMPTY, KEY_CALENDAR_ENABLE_BTN, KEY_CALENDAR_LIST, KEY_CALENDAR_NEXT_WEEK,
    KEY_CALENDAR_PREV_WEEK, KEY_CALENDAR_REQUEST_BTN, KEY_CALENDAR_SETTINGS_BTN,
    KEY_CALENDAR_TODAY, KEY_CALENDAR_TODAY_MARKER, KEY_CALENDAR_WEEK_BAR,
};
use glance_ui::notch_shell::{NotchShellState, on_key, poll, view};
use rune::{Env, Runtime};

// 2026-11-23 00:00:00 UTC (Monday)
const WEEK_START_UTC: i64 = 1_795_392_000;
// 2026-11-24 10:15:00 UTC (Tuesday)
const NOW_UTC: i64 = 1_795_515_300;
const HOUR: i64 = 3_600;
const MIN: i64 = 60;

fn make_runtime() -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let mut state =
        NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default())
            .with_command_sink(Arc::new(move |cmd| {
                if let Ok(mut guard) = sink_log.lock() {
                    guard.push(cmd);
                }
            }));
    state.set_scene_phase(NotchPhase::ExpandedNotch);

    let mut rt = Runtime::new(
        state,
        view,
        NotchDimensions::overlay_canvas_size(),
        Env::new(true, 2.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    (rt, commands)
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

fn week_snapshot(now: i64, items: Vec<CalendarItem>) -> CalendarWeekSnapshot {
    CalendarWeekSnapshot::new(
        0,
        local_day_start_epoch_secs(now, 0) + 24 * HOUR,
        week_bounds(WEEK_START_UTC),
        items,
        now,
    )
}

fn event(id: &str, title: &str, start: i64, end: i64) -> CalendarItem {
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

fn reminder(id: &str, title: &str, due: i64) -> CalendarItem {
    CalendarItem {
        id: id.into(),
        calendar_id: "rem-work".into(),
        title: title.into(),
        color: CalendarColor::DEFAULT_ORANGE,
        start_epoch_secs: due,
        end_epoch_secs: due,
        is_all_day: false,
        utc_offset_secs: None,
        kind: CalendarItemKind::Reminder { completed: false },
    }
}

fn busy_week(now: i64) -> CalendarWeekSnapshot {
    let tuesday = WEEK_START_UTC + 24 * HOUR;
    let mut items = Vec::new();
    for index in 0..12 {
        let start = tuesday + (8 + index / 2) * HOUR + (index % 2) * 30 * MIN;
        items.push(event(
            &format!("ev-{index}"),
            &format!("Meeting {index}"),
            start,
            start + 20 * MIN,
        ));
    }
    items.push(reminder(
        "rem-pr",
        "Ship Calendar PR",
        tuesday + 7 * HOUR + 55 * MIN,
    ));
    items.push(event(
        "ev-friday",
        "Friday Retro",
        WEEK_START_UTC + 4 * 24 * HOUR + 15 * HOUR,
        WEEK_START_UTC + 4 * 24 * HOUR + 16 * HOUR,
    ));
    week_snapshot(now, items)
}

fn truncated_week(now: i64) -> CalendarWeekSnapshot {
    let tuesday = WEEK_START_UTC + 24 * HOUR;
    let friday = WEEK_START_UTC + 4 * 24 * HOUR;
    let mut items: Vec<CalendarItem> = (0..MAX_ITEMS_PER_DAY + 4)
        .map(|index| {
            let start = tuesday + 7 * HOUR + index as i64 * 10 * MIN;
            event(
                &format!("ev-tue-{index}"),
                "Busy Tuesday",
                start,
                start + 8 * MIN,
            )
        })
        .collect();
    items.push(event(
        "ev-friday-retro",
        "Friday Retro",
        friday + 15 * HOUR,
        friday + 16 * HOUR,
    ));
    week_snapshot(now, items)
}

fn element_text(rt: &Runtime<NotchShellState>, key: &str) -> String {
    rt.elements()
        .iter()
        .find(|el| !el.exiting && el.key.as_deref() == Some(key))
        .and_then(|el| el.text.clone())
        .unwrap_or_else(|| panic!("expected text for {key:?}"))
}

fn click_key(rt: &mut Runtime<NotchShellState>, key: &str) {
    let (rect, _) = rt
        .presented(key)
        .unwrap_or_else(|| panic!("expected key {key:?} to be presented"));
    let cx = rect[0] + rect[2] * 0.5;
    let cy = rect[1] + rect[3] * 0.5;
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 120.0);
    // Let any exiting rows finish their presence transition before inspecting the tree.
    step_frames(rt, 30);
}

fn step_frames(rt: &mut Runtime<NotchShellState>, frames: usize) {
    for _ in 0..frames {
        rt.frame(1.0 / 120.0);
    }
}

/// Calendar clicks move the pointer into the expanded notch, which legitimately claims the
/// hover-scoped paste shortcut. These tests assert that no EventKit work is emitted.
fn non_hotkey_commands(commands: &Arc<Mutex<Vec<PlatformCommand>>>) -> Vec<PlatformCommand> {
    commands
        .lock()
        .expect("commands lock")
        .iter()
        .filter(|command| !matches!(command, PlatformCommand::SetShelfPasteShortcut { .. }))
        .cloned()
        .collect()
}

fn live_element(rt: &Runtime<NotchShellState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| !element.exiting && element.key.as_deref() == Some(key))
}

fn assert_contained_in(child: [f32; 4], parent: [f32; 4], label: &str) {
    let eps = 0.5;
    assert!(
        child[0] + eps >= parent[0]
            && child[1] + eps >= parent[1]
            && child[0] + child[2] <= parent[0] + parent[2] + eps
            && child[1] + child[3] <= parent[1] + parent[3] + eps,
        "{label} rect {child:?} overflows parent {parent:?}"
    );
}

fn assert_horizontally_centered(child: [f32; 4], parent: [f32; 4], label: &str) {
    let eps = 0.75;
    let child_center = child[0] + child[2] * 0.5;
    let parent_center = parent[0] + parent[2] * 0.5;
    assert!(
        (child_center - parent_center).abs() <= eps,
        "{label} rect {child:?} must be centered in {parent:?}: child_center={child_center}, \
         parent_center={parent_center}"
    );
}

fn set_authorized_week(rt: &mut Runtime<NotchShellState>, snapshot: CalendarWeekSnapshot) {
    rt.update(|state, _tx| {
        state.set_calendar_scene(CalendarAuthStatus::Authorized, Some(snapshot), NOW_UTC);
    });
    rt.frame(1.0 / 120.0);
    step_frames(rt, 40);
}

#[test]
fn disabled_state_renders_enable_cta_and_clicking_enables_without_collapsing_notch() {
    let (mut rt, commands) = make_runtime();

    let (card_rect, _) = rt.presented(KEY_CALENDAR_CARD).expect("calendar card");
    let (btn_rect, _) = rt
        .presented(KEY_CALENDAR_ENABLE_BTN)
        .expect("enable button");
    assert_contained_in(btn_rect, card_rect, "calendar-enable");
    assert_horizontally_centered(btn_rect, card_rect, "calendar-enable");
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    click_key(&mut rt, KEY_CALENDAR_ENABLE_BTN);

    assert!(
        rt.state.machine().is_expanded(),
        "clicking calendar enable button must not collapse notch"
    );
    assert!(rt.state.machine().calendar().is_enabled());
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::InitCalendar)
    );
}

#[test]
fn not_determined_state_renders_allow_access_cta_and_requests_access_without_collapsing() {
    let (mut rt, commands) = make_runtime();
    rt.update(|state, _tx| {
        state.set_calendar_scene(
            CalendarAuthStatus::NotDetermined,
            None,
            WEEK_START_UTC + 10 * HOUR,
        );
    });
    rt.frame(1.0 / 120.0);

    let (card_rect, _) = rt.presented(KEY_CALENDAR_CARD).expect("calendar card");
    let (btn_rect, _) = rt
        .presented(KEY_CALENDAR_REQUEST_BTN)
        .expect("allow access button");
    assert_contained_in(btn_rect, card_rect, "calendar-request-access");
    assert_horizontally_centered(btn_rect, card_rect, "calendar-request-access");
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    click_key(&mut rt, KEY_CALENDAR_REQUEST_BTN);

    assert!(
        rt.state.machine().is_expanded(),
        "clicking Allow Access must not collapse notch"
    );
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RequestCalendarAccess)
    );
}

#[test]
fn denied_and_empty_week_render_cleanly_inside_card_with_zero_blur() {
    let (mut rt, _commands) = make_runtime();

    rt.update(|state, _tx| {
        state.set_calendar_scene(CalendarAuthStatus::Denied, None, NOW_UTC);
    });
    rt.frame(1.0 / 120.0);
    let (card_rect, _) = rt.presented(KEY_CALENDAR_CARD).expect("calendar card");
    let (denied_rect, _) = rt.presented(KEY_CALENDAR_DENIED).expect("denied state");
    let (settings_rect, _) = rt
        .presented(KEY_CALENDAR_SETTINGS_BTN)
        .expect("privacy settings button");
    assert_contained_in(denied_rect, card_rect, "calendar-denied");
    assert_contained_in(settings_rect, card_rect, "calendar-open-settings");
    assert_horizontally_centered(settings_rect, card_rect, "calendar-open-settings");
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    let empty = week_snapshot(NOW_UTC, Vec::new());
    set_authorized_week(&mut rt, empty);

    let (empty_rect, _) = rt.presented(KEY_CALENDAR_EMPTY).expect("empty state");
    assert_contained_in(empty_rect, card_rect, "calendar-empty");
    let (bar_rect, _) = rt.presented(KEY_CALENDAR_WEEK_BAR).expect("week bar");
    assert_contained_in(bar_rect, card_rect, "calendar-week-bar");
    for index in 0..DAYS_PER_WEEK {
        let key = format!("calendar-day-{index}");
        let (chip_rect, _) = rt
            .presented(&key)
            .unwrap_or_else(|| panic!("expected {key}"));
        assert_contained_in(chip_rect, bar_rect, &key);
    }
    let (today_rect, _) = rt
        .presented(KEY_CALENDAR_TODAY_MARKER)
        .expect("today marker");
    assert_contained_in(
        today_rect,
        rt.presented("calendar-day-1").expect("tuesday chip").0,
        "calendar-today-marker",
    );
    assert!(!live_element(&rt, KEY_CALENDAR_LIST));
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));
}

#[test]
fn selecting_a_day_shows_its_whole_schedule_and_selected_chip_without_collapsing() {
    let (mut rt, commands) = make_runtime();
    let snapshot = busy_week(NOW_UTC);
    set_authorized_week(&mut rt, snapshot);
    commands.lock().expect("commands lock").clear();

    // Today is Tuesday (index 1) and its schedule is selected by default.
    assert_eq!(rt.state.machine().calendar().selected_day(), 1);
    let (list_rect, _) = rt.presented(KEY_CALENDAR_LIST).expect("calendar list");
    let (selected_rect, _) = rt
        .presented(KEY_CALENDAR_DAY_SELECTED)
        .expect("selected chip marker");
    assert_contained_in(
        selected_rect,
        rt.presented("calendar-day-1").expect("tuesday chip").0,
        "calendar-day-selected",
    );
    for index in 0..12 {
        assert!(
            rt.presented(&format!("calendar-item-ev-{index}")).is_some(),
            "every event on the selected day must be built, even off-screen"
        );
    }
    assert!(rt.presented("calendar-item-rem-pr").is_some());

    // Selecting Friday rebuilds the list with Friday's event only.
    click_key(&mut rt, "calendar-day-4");
    assert_eq!(rt.state.machine().calendar().selected_day(), 4);
    assert!(rt.state.machine().is_expanded());
    let (friday_rect, _) = rt
        .presented(KEY_CALENDAR_DAY_SELECTED)
        .expect("selected marker");
    assert_contained_in(
        friday_rect,
        rt.presented("calendar-day-4").expect("friday chip").0,
        "calendar-day-selected",
    );
    assert!(live_element(&rt, "calendar-item-ev-friday"));
    assert!(!live_element(&rt, "calendar-item-ev-0"));
    assert_contained_in(
        rt.presented("calendar-item-ev-friday")
            .expect("friday event")
            .0,
        list_rect,
        "calendar-item-ev-friday",
    );
    assert!(
        non_hotkey_commands(&commands).is_empty(),
        "day selection must not emit EventKit commands"
    );

    // Monday is empty: the empty-day state replaces the list inside the same card.
    click_key(&mut rt, "calendar-day-0");
    assert_eq!(rt.state.machine().calendar().selected_day(), 0);
    let (empty_rect, _) = rt.presented(KEY_CALENDAR_EMPTY).expect("empty monday");
    assert_contained_in(
        empty_rect,
        rt.presented(KEY_CALENDAR_CARD).expect("card").0,
        "empty",
    );
    assert!(!live_element(&rt, KEY_CALENDAR_LIST));
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));
}

#[test]
fn previous_week_and_today_controls_update_selection_without_per_day_queries() {
    let (mut rt, commands) = make_runtime();
    let snapshot = busy_week(NOW_UTC);
    set_authorized_week(&mut rt, snapshot);
    click_key(&mut rt, "calendar-day-3");
    commands.lock().expect("commands lock").clear();

    click_key(&mut rt, KEY_CALENDAR_PREV_WEEK);
    assert_eq!(rt.state.machine().calendar().week_offset_weeks(), -1);
    assert_eq!(rt.state.machine().calendar().selected_day(), 3);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar {
                week_offset_weeks: -1
            }),
        "previous-week control must request exactly one week query"
    );

    commands.lock().expect("commands lock").clear();
    click_key(&mut rt, KEY_CALENDAR_TODAY);
    assert_eq!(rt.state.machine().calendar().week_offset_weeks(), 0);
    assert_eq!(rt.state.machine().calendar().selected_day(), 1);
    assert!(
        non_hotkey_commands(&commands).is_empty(),
        "Today on an already-loaded current week must not query EventKit again"
    );

    commands.lock().expect("commands lock").clear();
    click_key(&mut rt, KEY_CALENDAR_NEXT_WEEK);
    assert_eq!(rt.state.machine().calendar().week_offset_weeks(), 1);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar {
                week_offset_weeks: 1
            })
    );
    assert!(rt.state.machine().is_expanded());
}

#[test]
fn busy_day_scrolls_to_show_every_item_and_resets_when_the_day_changes() {
    let (mut rt, _commands) = make_runtime();
    let snapshot = busy_week(NOW_UTC);
    set_authorized_week(&mut rt, snapshot);

    let (list_rect, _) = rt.presented(KEY_CALENDAR_LIST).expect("calendar list");
    assert!(
        list_rect[3] > 0.0 && list_rect[3] < 120.0,
        "bounded list viewport"
    );
    let (last_before, _) = rt.presented("calendar-item-ev-11").expect("last event");
    assert!(
        last_before[1] >= list_rect[1] + list_rect[3] - 1.0,
        "the last item should start hidden below the bounded viewport: {last_before:?} vs {list_rect:?}"
    );
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    let cx = list_rect[0] + list_rect[2] * 0.5;
    let cy = list_rect[1] + list_rect[3] * 0.5;
    rt.pointer_move(cx, cy);
    for _ in 0..12 {
        rt.wheel(cx, cy, -120.0);
        step_frames(&mut rt, 6);
    }
    step_frames(&mut rt, 60);

    let (last_after, _) = rt.presented("calendar-item-ev-11").expect("last event");
    assert!(
        last_after[1] < list_rect[1] + list_rect[3] && last_after[1] + last_after[3] > list_rect[1],
        "scrolling must reveal the last item inside the viewport: {last_after:?} vs {list_rect:?}"
    );
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // Changing days resets the list to the top: a fresh busy day starts with item 0 visible.
    click_key(&mut rt, "calendar-day-0");
    click_key(&mut rt, "calendar-day-1");
    let (first_after, _) = rt.presented("calendar-item-ev-0").expect("first event");
    assert_contained_in(first_after, list_rect, "calendar-item-ev-0 after reset");
}

#[test]
fn reminder_rows_toggle_inline_on_the_selected_day_without_collapsing() {
    let (mut rt, commands) = make_runtime();
    let snapshot = busy_week(NOW_UTC);
    set_authorized_week(&mut rt, snapshot);
    commands.lock().expect("commands lock").clear();

    click_key(&mut rt, "calendar-item-rem-pr");
    assert!(rt.state.machine().is_expanded());
    assert!(
        rt.state
            .machine()
            .calendar()
            .snapshot()
            .expect("snapshot")
            .items_for_day(1)
            .iter()
            .find(|item| item.id == "rem-pr")
            .expect("reminder")
            .is_completed()
    );
    assert!(commands.lock().expect("commands lock").contains(
        &PlatformCommand::SetReminderCompleted {
            id: "rem-pr".into(),
            completed: true,
        }
    ));

    commands.lock().expect("commands lock").clear();
    click_key(&mut rt, "calendar-item-rem-pr");
    assert!(
        !rt.state
            .machine()
            .calendar()
            .snapshot()
            .expect("snapshot")
            .items_for_day(1)
            .iter()
            .find(|item| item.id == "rem-pr")
            .expect("reminder")
            .is_completed()
    );
    assert!(commands.lock().expect("commands lock").contains(
        &PlatformCommand::SetReminderCompleted {
            id: "rem-pr".into(),
            completed: false,
        }
    ));
}

#[test]
fn authorization_grant_replaces_the_access_prompt_with_the_week() {
    let (mut rt, commands) = make_runtime();
    rt.update(|state, _tx| {
        state.set_calendar_scene(CalendarAuthStatus::NotDetermined, None, NOW_UTC);
    });
    rt.frame(1.0 / 120.0);
    step_frames(&mut rt, 40);

    assert!(live_element(&rt, KEY_CALENDAR_REQUEST_BTN));
    assert!(
        !live_element(&rt, KEY_CALENDAR_WEEK_BAR),
        "an unauthorized calendar cannot present a week bar"
    );

    commands.lock().expect("commands lock").clear();
    let tuesday = WEEK_START_UTC + 24 * HOUR;
    let snapshot = week_snapshot(
        NOW_UTC,
        vec![event(
            "ev-lunch",
            "Lunch",
            tuesday + 12 * HOUR,
            tuesday + 13 * HOUR,
        )],
    );
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::CalendarAuthChanged(CalendarAuthStatus::Authorized),
            tx,
        );
        let _ = state.dispatch(
            PlatformEvent::CalendarUpdated {
                snapshot,
                now_epoch_secs: NOW_UTC,
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    step_frames(&mut rt, 40);

    assert!(
        !live_element(&rt, KEY_CALENDAR_REQUEST_BTN),
        "the grant prompt must disappear as soon as access is granted"
    );
    assert!(
        live_element(&rt, KEY_CALENDAR_WEEK_BAR),
        "the week must appear without a relaunch"
    );
    assert!(live_element(&rt, "calendar-item-ev-lunch"));
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar {
                week_offset_weeks: 0
            }),
        "the grant must ask the adapter for the current week"
    );
}

#[test]
fn midnight_rollover_schedules_single_wake_and_refreshes_the_loaded_week() {
    let (mut rt, commands) = make_runtime();

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::SetCalendarEnabled(true), tx);
        let _ = state.dispatch(
            PlatformEvent::CalendarAuthChanged(CalendarAuthStatus::Authorized),
            tx,
        );
    });
    commands.lock().expect("commands lock").clear();

    let two_secs_before_midnight = WEEK_START_UTC + 24 * HOUR - 2;
    let snap = week_snapshot(two_secs_before_midnight, Vec::new());
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::CalendarUpdated {
                snapshot: snap,
                now_epoch_secs: two_secs_before_midnight,
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    assert!(
        rt.wake_deadline().is_some(),
        "midnight rollover must schedule a single Rune wake deadline"
    );

    step_frames(&mut rt, 120);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar {
                week_offset_weeks: 0
            })
    );

    step_frames(&mut rt, 180);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar {
                week_offset_weeks: 0
            })
    );
    assert_eq!(
        rt.wake_deadline(),
        None,
        "after firing midnight rollover, zero periodic timers remain"
    );
}

#[test]
fn truncation_badge_is_attributed_to_the_selected_day_only() {
    let (mut rt, _commands) = make_runtime();
    set_authorized_week(&mut rt, truncated_week(NOW_UTC));

    // Today is Tuesday: it dropped four rows, so the selected day shows "+4".
    assert_eq!(rt.state.machine().calendar().selected_day(), 1);
    let tuesday_count = element_text(&rt, KEY_CALENDAR_COUNT);
    assert!(
        tuesday_count.ends_with("+4"),
        "the truncated selected day must show its own +4: {tuesday_count:?}"
    );

    // Friday is complete in the same truncated week: no "+N" may leak onto it.
    click_key(&mut rt, "calendar-day-4");
    assert_eq!(rt.state.machine().calendar().selected_day(), 4);
    let friday_count = element_text(&rt, KEY_CALENDAR_COUNT);
    assert_eq!(friday_count, "1 item");
    assert!(
        !friday_count.contains('+'),
        "a complete day must never display another day's truncation: {friday_count:?}"
    );

    // Monday is empty: still no truncation badge.
    click_key(&mut rt, "calendar-day-0");
    let monday_count = element_text(&rt, KEY_CALENDAR_COUNT);
    assert_eq!(monday_count, "Clear");
    assert!(!monday_count.contains('+'));
    assert!(rt.state.machine().is_expanded());
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));
}
