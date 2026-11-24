use std::sync::{Arc, Mutex};

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDaySnapshot, CalendarItem, CalendarItemKind,
};
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::calendar_strip::{
    KEY_CALENDAR_CARD, KEY_CALENDAR_DENIED, KEY_CALENDAR_EMPTY, KEY_CALENDAR_ENABLE_BTN,
    KEY_CALENDAR_LIST, KEY_CALENDAR_REQUEST_BTN, KEY_CALENDAR_SETTINGS_BTN,
};
use glance_ui::notch_shell::{NotchShellState, on_key, poll, view};
use rune::{Env, Runtime};

// 2026-11-24 00:00:00 UTC
const DAY_START_UTC: i64 = 1_795_478_400;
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
}

fn step_seconds(rt: &mut Runtime<NotchShellState>, seconds: f64) {
    let steps = (seconds * 120.0).ceil() as usize;
    let dt = 1.0 / 120.0;
    for _ in 0..steps {
        rt.frame(dt);
    }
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

#[test]
fn disabled_state_renders_enable_cta_and_clicking_enables_without_collapsing_notch() {
    let (mut rt, commands) = make_runtime();

    let (card_rect, _) = rt.presented(KEY_CALENDAR_CARD).expect("calendar card");
    let (btn_rect, _) = rt
        .presented(KEY_CALENDAR_ENABLE_BTN)
        .expect("enable button");
    assert_contained_in(btn_rect, card_rect, "calendar-enable");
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
            DAY_START_UTC + 10 * HOUR,
        );
    });
    rt.frame(1.0 / 120.0);

    let (card_rect, _) = rt.presented(KEY_CALENDAR_CARD).expect("calendar card");
    let (btn_rect, _) = rt
        .presented(KEY_CALENDAR_REQUEST_BTN)
        .expect("allow access button");
    assert_contained_in(btn_rect, card_rect, "calendar-request-access");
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
fn denied_and_empty_states_render_cleanly_inside_card_with_zero_blur() {
    let (mut rt, _commands) = make_runtime();

    rt.update(|state, _tx| {
        state.set_calendar_scene(CalendarAuthStatus::Denied, None, DAY_START_UTC + 10 * HOUR);
    });
    rt.frame(1.0 / 120.0);
    let (card_rect, _) = rt.presented(KEY_CALENDAR_CARD).expect("calendar card");
    let (denied_rect, _) = rt.presented(KEY_CALENDAR_DENIED).expect("denied state");
    let (settings_rect, _) = rt
        .presented(KEY_CALENDAR_SETTINGS_BTN)
        .expect("privacy settings button");
    assert_contained_in(denied_rect, card_rect, "calendar-denied");
    assert_contained_in(settings_rect, card_rect, "calendar-open-settings");
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    let empty_snap =
        CalendarDaySnapshot::from_epoch_and_offset(DAY_START_UTC + 10 * HOUR, 0, Vec::new());
    rt.update(|state, _tx| {
        state.set_calendar_scene(
            CalendarAuthStatus::Authorized,
            Some(empty_snap),
            DAY_START_UTC + 10 * HOUR,
        );
    });
    rt.frame(1.0 / 120.0);
    let (empty_rect, _) = rt.presented(KEY_CALENDAR_EMPTY).expect("empty state");
    assert_contained_in(empty_rect, card_rect, "calendar-empty");
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));
}

#[test]
fn authorized_strip_displays_upcoming_items_without_overflow_and_toggles_reminders_inline() {
    let (mut rt, commands) = make_runtime();
    let now = DAY_START_UTC + 10 * HOUR + 15 * MIN;
    let snapshot = CalendarDaySnapshot::from_epoch_and_offset(
        now,
        0,
        vec![
            CalendarItem {
                id: "ev-past".into(),
                calendar_id: "cal-work".into(),
                title: "Past Breakfast".into(),
                color: CalendarColor::DEFAULT_GREEN,
                start_epoch_secs: DAY_START_UTC + 8 * HOUR,
                end_epoch_secs: DAY_START_UTC + 9 * HOUR,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "ev-standup".into(),
                calendar_id: "cal-work".into(),
                title: "Daily Engineering Standup".into(),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: DAY_START_UTC + 10 * HOUR,
                end_epoch_secs: DAY_START_UTC + 10 * HOUR + 30 * MIN,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "ev-design".into(),
                calendar_id: "cal-design".into(),
                title: "Notch Motion Review".into(),
                color: CalendarColor::DEFAULT_PURPLE,
                start_epoch_secs: DAY_START_UTC + 11 * HOUR,
                end_epoch_secs: DAY_START_UTC + 12 * HOUR,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "rem-pr".into(),
                calendar_id: "rem-work".into(),
                title: "Ship EventKit Calendar PR".into(),
                color: CalendarColor::DEFAULT_ORANGE,
                start_epoch_secs: DAY_START_UTC + 14 * HOUR,
                end_epoch_secs: DAY_START_UTC + 14 * HOUR,
                is_all_day: false,
                kind: CalendarItemKind::Reminder { completed: false },
            },
            CalendarItem {
                id: "ev-late".into(),
                calendar_id: "cal-work".into(),
                title: "Late Afternoon Wrap".into(),
                color: CalendarColor::DEFAULT_GREEN,
                start_epoch_secs: DAY_START_UTC + 16 * HOUR,
                end_epoch_secs: DAY_START_UTC + 17 * HOUR,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
        ],
    );

    rt.update(|state, _tx| {
        state.set_calendar_scene(CalendarAuthStatus::Authorized, Some(snapshot), now);
    });
    rt.frame(1.0 / 120.0);

    let (card_rect, _) = rt.presented(KEY_CALENDAR_CARD).expect("calendar card");
    let (list_rect, _) = rt.presented(KEY_CALENDAR_LIST).expect("calendar list");
    assert_contained_in(list_rect, card_rect, "calendar-list");

    for key in [
        "calendar-item-ev-standup",
        "calendar-item-ev-design",
        "calendar-item-rem-pr",
    ] {
        let (item_rect, _) = rt
            .presented(key)
            .unwrap_or_else(|| panic!("expected visible item {key:?}"));
        assert_contained_in(item_rect, card_rect, key);
    }

    assert!(
        rt.presented("calendar-item-ev-past").is_none(),
        "ended timed event must be filtered out"
    );
    assert!(
        rt.presented("calendar-item-ev-late").is_none(),
        "4th upcoming item must be capped cleanly to prevent vertical overflow"
    );
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // Clicking the reminder row toggles completion inline without collapsing the notch.
    click_key(&mut rt, "calendar-item-rem-pr");
    assert!(rt.state.machine().is_expanded());
    assert!(
        rt.state
            .machine()
            .calendar()
            .snapshot()
            .expect("snapshot")
            .items()
            .iter()
            .find(|i| i.id == "rem-pr")
            .expect("reminder")
            .is_completed()
    );
    assert!(commands.lock().expect("commands lock").contains(
        &PlatformCommand::SetReminderCompleted {
            id: "rem-pr".into(),
            completed: true,
        }
    ));

    // Clicking again toggles back to incomplete.
    commands.lock().expect("commands lock").clear();
    click_key(&mut rt, "calendar-item-rem-pr");
    assert!(
        !rt.state
            .machine()
            .calendar()
            .snapshot()
            .expect("snapshot")
            .items()
            .iter()
            .find(|i| i.id == "rem-pr")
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
fn midnight_rollover_schedules_single_wake_and_fires_refresh_calendar() {
    let (mut rt, commands) = make_runtime();

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::SetCalendarEnabled(true), tx);
        let _ = state.dispatch(
            PlatformEvent::CalendarAuthChanged(CalendarAuthStatus::Authorized),
            tx,
        );
    });
    commands.lock().expect("commands lock").clear();

    let two_secs_before_midnight = DAY_START_UTC + 24 * HOUR - 2;
    let snap = CalendarDaySnapshot::from_epoch_and_offset(two_secs_before_midnight, 0, Vec::new());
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

    step_seconds(&mut rt, 1.0);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar)
    );

    step_seconds(&mut rt, 1.5);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar)
    );
    assert_eq!(
        rt.wake_deadline(),
        None,
        "after firing midnight rollover, zero periodic timers remain"
    );
}
