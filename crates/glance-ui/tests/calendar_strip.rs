use std::sync::{Arc, Mutex};

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekRequest, CalendarWeekSnapshot, DAYS_PER_WEEK, MAX_ITEMS_PER_DAY,
    local_day_start_epoch_secs,
};
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::calendar_strip::{
    KEY_CALENDAR_CARD, KEY_CALENDAR_COUNT, KEY_CALENDAR_DAY_SELECTED, KEY_CALENDAR_DENIED,
    KEY_CALENDAR_EMPTY, KEY_CALENDAR_ENABLE_BTN, KEY_CALENDAR_HEADER, KEY_CALENDAR_LIST,
    KEY_CALENDAR_NEXT_WEEK, KEY_CALENDAR_PREV_WEEK, KEY_CALENDAR_REQUEST_BTN,
    KEY_CALENDAR_SETTINGS_BTN, KEY_CALENDAR_TODAY, KEY_CALENDAR_TODAY_MARKER,
    KEY_CALENDAR_WEEK_BAR,
};
use glance_ui::notch_shell::{NotchShellState, on_key, poll, view};
use glance_ui::theme;
use rune::{ElementInfo, Env, Runtime};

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
        .filter(|command| {
            // Neither is an EventKit command: the paste shortcut is a registration, and
            // HoverTrace is the #84 hover diagnostic written to the app's data root.
            !matches!(
                command,
                PlatformCommand::SetShelfPasteShortcut { .. } | PlatformCommand::HoverTrace { .. }
            )
        })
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

fn element_index(els: &[ElementInfo], key: &str) -> usize {
    els.iter()
        .position(|element| !element.exiting && element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected a live element keyed {key:?}"))
}

fn is_descendant_of(els: &[ElementInfo], child: usize, ancestor: usize) -> bool {
    let mut parent = els[child].parent;
    while let Some(index) = parent {
        if index == ancestor {
            return true;
        }
        parent = els[index].parent;
    }
    false
}

fn child_indices(els: &[ElementInfo], parent: usize) -> Vec<usize> {
    els.iter()
        .enumerate()
        .filter(|(_, element)| !element.exiting && element.parent == Some(parent))
        .map(|(index, _)| index)
        .collect()
}

fn assert_approx(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= 0.5,
        "{label}: expected {expected}, got {actual}"
    );
}

fn assert_size_approx(actual: [f32; 2], expected: [f32; 2], label: &str) {
    assert_approx(actual[0], expected[0], &format!("{label} width"));
    assert_approx(actual[1], expected[1], &format!("{label} height"));
}

fn assert_color_approx(actual: rune::Color, expected: rune::Color, label: &str) {
    for (channel, actual, expected) in [
        ("r", actual.r, expected.r),
        ("g", actual.g, expected.g),
        ("b", actual.b, expected.b),
        ("a", actual.a, expected.a),
    ] {
        assert!(
            (actual - expected).abs() <= 0.01,
            "{label} {channel} channel: expected {expected}, got {actual}"
        );
    }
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
                week: CalendarWeekRequest::Offset(-1)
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
                week: CalendarWeekRequest::Offset(1)
            })
    );
    assert!(rt.state.machine().is_expanded());
}

#[test]
fn week_nav_arrows_flank_the_week_strip_at_full_height_and_page_the_week() {
    let (mut rt, commands) = make_runtime();
    set_authorized_week(&mut rt, busy_week(NOW_UTC));
    commands.lock().expect("commands lock").clear();

    let (card_rect, _) = rt.presented(KEY_CALENDAR_CARD).expect("calendar card");
    let (bar_rect, _) = rt.presented(KEY_CALENDAR_WEEK_BAR).expect("week bar");
    let (prev_rect, _) = rt
        .presented(KEY_CALENDAR_PREV_WEEK)
        .expect("previous week arrow");
    let (next_rect, _) = rt
        .presented(KEY_CALENDAR_NEXT_WEEK)
        .expect("next week arrow");

    assert_contained_in(prev_rect, bar_rect, "previous week arrow");
    assert_contained_in(next_rect, bar_rect, "next week arrow");
    assert_contained_in(bar_rect, card_rect, "calendar-week-bar");
    let (header_rect, _) = rt.presented(KEY_CALENDAR_HEADER).expect("calendar header");
    let (list_rect, _) = rt.presented(KEY_CALENDAR_LIST).expect("calendar list");
    for (label, rect) in [
        ("calendar-header", header_rect),
        ("calendar-week-bar", bar_rect),
        ("calendar-list", list_rect),
    ] {
        assert!(
            rect[0] >= card_rect[0] + 11.5,
            "{label} left edge {} must sit at least 12 pt inside calendar card {}",
            rect[0],
            card_rect[0]
        );
    }
    assert_size_approx(
        [prev_rect[2], prev_rect[3]],
        [24.0, bar_rect[3]],
        "previous week arrow",
    );
    assert_size_approx(
        [next_rect[2], next_rect[3]],
        [24.0, bar_rect[3]],
        "next week arrow",
    );
    assert_approx(prev_rect[1], bar_rect[1], "previous arrow top");
    assert_approx(next_rect[1], bar_rect[1], "next arrow top");
    assert_approx(prev_rect[0], bar_rect[0], "previous arrow left edge");
    assert_approx(
        next_rect[0] + next_rect[2],
        bar_rect[0] + bar_rect[2],
        "next arrow right edge",
    );

    {
        let els = rt.elements();
        let bar_index = element_index(&els, KEY_CALENDAR_WEEK_BAR);
        let prev_index = element_index(&els, KEY_CALENDAR_PREV_WEEK);
        let next_index = element_index(&els, KEY_CALENDAR_NEXT_WEEK);
        let header_index = element_index(&els, KEY_CALENDAR_HEADER);

        assert_eq!(
            els[prev_index].parent,
            Some(bar_index),
            "the previous-week arrow must be a child of the week strip"
        );
        assert_eq!(
            els[next_index].parent,
            Some(bar_index),
            "the next-week arrow must be a child of the week strip"
        );
        assert!(
            !is_descendant_of(&els, prev_index, header_index),
            "the previous-week arrow must no longer live in the header"
        );
        assert!(
            !is_descendant_of(&els, next_index, header_index),
            "the next-week arrow must no longer live in the header"
        );

        for (label, arrow_index) in [("previous", prev_index), ("next", next_index)] {
            let arrow = &els[arrow_index];
            assert_approx(arrow.radius, 7.0, &format!("{label} arrow radius"));
            assert_color_approx(
                arrow.fill,
                theme::notch::ink_primary().alpha(0.05),
                &format!("{label} arrow resting fill"),
            );
            let icon_children = child_indices(&els, arrow_index);
            assert_eq!(
                icon_children.len(),
                1,
                "the {label}-week arrow must contain exactly its chevron"
            );
            let icon = &els[icon_children[0]];
            assert_size_approx([icon.rect[2], icon.rect[3]], [13.0, 13.0], label);
            assert_horizontally_centered(icon.rect, els[arrow_index].rect, label);
            let icon_center_y = icon.rect[1] + icon.rect[3] * 0.5;
            let arrow_center_y = els[arrow_index].rect[1] + els[arrow_index].rect[3] * 0.5;
            assert!(
                (icon_center_y - arrow_center_y).abs() <= 0.75,
                "the {label} chevron must be vertically centered in its button"
            );
        }
    }

    let mut day_widths = Vec::new();
    for index in 0..DAYS_PER_WEEK {
        let key = format!("calendar-day-{index}");
        let (day_rect, _) = rt
            .presented(&key)
            .unwrap_or_else(|| panic!("expected {key}"));
        assert_contained_in(day_rect, bar_rect, &key);
        day_widths.push(day_rect[2]);
    }
    let narrowest = day_widths.iter().copied().fold(f32::INFINITY, f32::min);
    let widest = day_widths.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        widest - narrowest <= 0.75,
        "all seven day cells must share the remaining width equally: {day_widths:?}"
    );

    click_key(&mut rt, KEY_CALENDAR_PREV_WEEK);
    assert_eq!(rt.state.machine().calendar().week_offset_weeks(), -1);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar {
                week: CalendarWeekRequest::Offset(-1)
            }),
        "the previous-week arrow must request exactly the previous week"
    );

    commands.lock().expect("commands lock").clear();
    click_key(&mut rt, KEY_CALENDAR_NEXT_WEEK);
    assert_eq!(rt.state.machine().calendar().week_offset_weeks(), 0);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar {
                week: CalendarWeekRequest::Offset(0)
            }),
        "the next-week arrow must page forward from the shown week"
    );
    assert!(rt.state.machine().is_expanded());
}

#[test]
fn today_pill_is_dim_on_todays_week_and_a_visible_pill_on_another_week() {
    let (mut rt, _commands) = make_runtime();
    set_authorized_week(&mut rt, busy_week(NOW_UTC));

    {
        let (header_rect, _) = rt.presented(KEY_CALENDAR_HEADER).expect("calendar header");
        let (count_rect, _) = rt.presented(KEY_CALENDAR_COUNT).expect("calendar count");
        let (today_rect, _) = rt.presented(KEY_CALENDAR_TODAY).expect("Today button");
        assert_contained_in(count_rect, header_rect, "calendar-count");
        assert_contained_in(today_rect, header_rect, "Today pill");
        assert!(
            count_rect[0] + count_rect[2] <= today_rect[0],
            "the Today pill must not overlap the item count: {count_rect:?} vs {today_rect:?}"
        );

        let els = rt.elements();
        let today_index = element_index(&els, KEY_CALENDAR_TODAY);
        let today = &els[today_index];
        assert_approx(today.radius, 7.0, "Today pill radius");
        assert_eq!(today.inset, [7.0, 3.0, 7.0, 3.0]);
        assert!(
            today.fill.a <= 0.01,
            "Today must have no pill fill while the current week and today are shown: {:?}",
            today.fill
        );

        let text_children = child_indices(&els, today_index);
        assert_eq!(text_children.len(), 1, "Today must contain its label");
        let label = &els[text_children[0]];
        assert_eq!(label.text.as_deref(), Some("Today"));
        assert_eq!(label.text_style.as_ref().expect("text style").size, 10.0);
        assert_color_approx(
            label.text_color.expect("Today label color"),
            theme::notch::ink_tertiary(),
            "dimmed Today label",
        );
    }

    click_key(&mut rt, KEY_CALENDAR_NEXT_WEEK);
    assert_eq!(rt.state.machine().calendar().week_offset_weeks(), 1);

    {
        let els = rt.elements();
        let today_index = element_index(&els, KEY_CALENDAR_TODAY);
        let today = &els[today_index];
        assert_approx(
            today.fill.a,
            theme::notch::ink_primary().alpha(0.05).a,
            "visible Today pill fill",
        );
        let label = &els[child_indices(&els, today_index)[0]];
        assert_color_approx(
            label.text_color.expect("Today label color"),
            theme::notch::ink_secondary(),
            "visible Today label",
        );
    }

    click_key(&mut rt, KEY_CALENDAR_TODAY);
    assert_eq!(rt.state.machine().calendar().week_offset_weeks(), 0);
    let els = rt.elements();
    let today_index = element_index(&els, KEY_CALENDAR_TODAY);
    assert!(
        els[today_index].fill.a <= 0.01,
        "returning to today must restore the dimmed, fill-less label"
    );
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
                week: CalendarWeekRequest::Today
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
                week: CalendarWeekRequest::WeekStart(WEEK_START_UTC)
            })
    );

    step_frames(&mut rt, 180);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RefreshCalendar {
                week: CalendarWeekRequest::WeekStart(WEEK_START_UTC)
            })
    );
    assert_eq!(
        rt.wake_deadline(),
        None,
        "after firing midnight rollover, zero periodic timers remain"
    );
}

// REG-134: see docs/regressions.md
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
