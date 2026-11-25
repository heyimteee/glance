//! Memoized week Calendar & Reminders strip rendered in the right column of the expanded Home view.
//!
//! Uses `rune::memo` keyed on `(calendar.revision(), selected_day, display_minute_bucket)` so
//! unchanged animation frames and unrelated commits skip building this subtree entirely (zero
//! allocations), while day selection rebuilds exactly once. The selected day's complete schedule
//! lives in a bounded `El::scroll` viewport (zero offscreen layers, nonzero only for its axis).

use glance_core::calendar::{
    CalendarAuthStatus, CalendarDayBucket, CalendarItem, CalendarItemKind, CalendarWeekSnapshot,
    DAYS_PER_WEEK,
};
use glance_core::motion::MotionSpec;
use glance_core::platform::PlatformEvent;
use rune::{Cursor, El, ScrollSpec, col, el, memo, row, spacer, text};

use crate::notch_shell::NotchShellState;
use crate::{icons, theme};

pub const KEY_CALENDAR_CARD: &str = "slot-calendar";
pub const KEY_CALENDAR_HEADER: &str = "calendar-header";
pub const KEY_CALENDAR_COUNT: &str = "calendar-count";
pub const KEY_CALENDAR_WEEK_BAR: &str = "calendar-week-bar";
pub const KEY_CALENDAR_PREV_WEEK: &str = "calendar-week-prev";
pub const KEY_CALENDAR_NEXT_WEEK: &str = "calendar-week-next";
pub const KEY_CALENDAR_TODAY: &str = "calendar-today";
pub const KEY_CALENDAR_DAY_SELECTED: &str = "calendar-day-selected";
pub const KEY_CALENDAR_TODAY_MARKER: &str = "calendar-today-marker";
pub const KEY_CALENDAR_LIST: &str = "calendar-list";
pub const KEY_CALENDAR_EMPTY: &str = "calendar-empty";
pub const KEY_CALENDAR_ENABLE_BTN: &str = "calendar-enable";
pub const KEY_CALENDAR_REQUEST_BTN: &str = "calendar-request-access";
pub const KEY_CALENDAR_DENIED: &str = "calendar-denied";
pub const KEY_CALENDAR_SETTINGS_BTN: &str = "calendar-open-settings";

const PRIVACY_CALENDARS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";

const DAY_CHIP_HEIGHT: f32 = 30.0;
const ITEM_ROW_HEIGHT: f32 = 22.0;

/// Renders the right-column Calendar & Reminders week strip inside the expanded Home view.
///
/// Wrapped in [`rune::memo`] keyed on the calendar state's monotonic revision counter, the
/// selected day, and the current display minute bucket so unchanged commits incur zero rebuilds.
pub fn view(state: &NotchShellState) -> El {
    let cal = state.machine().calendar();
    let now_secs = state.calendar_now_epoch_secs();
    let motion = state.motion_spec();
    let memo_key = (
        cal.revision(),
        cal.selected_day(),
        now_secs.div_euclid(60),
        motion.speed(),
    );

    memo(KEY_CALENDAR_CARD, memo_key, || {
        build_card(state, now_secs, motion)
    })
}

fn build_card(state: &NotchShellState, now_secs: i64, motion: MotionSpec) -> El {
    let cal = state.machine().calendar();

    let inner = match cal.auth_status() {
        CalendarAuthStatus::Disabled => disabled_view(),
        CalendarAuthStatus::NotDetermined => request_access_view(),
        CalendarAuthStatus::Denied => denied_view(),
        CalendarAuthStatus::Authorized => week_view(
            cal.snapshot(),
            cal.selected_day(),
            cal.week_offset_weeks(),
            now_secs,
            motion,
        ),
    };

    // Avoid a rounded clip here: the scroll viewport only clips its own axis, and combining a
    // rounded clip with child text would force per-frame offscreen `Rgba16Float` layers.
    col()
        .grow(1.0)
        .shrink()
        .h_full()
        .min_h(0.0)
        .px(12.0)
        .py(8.0)
        .radius(14.0)
        .continuous_corners()
        .fill(theme::notch::surface_card())
        .border(1.0, theme::notch::hairline())
        .child(inner)
}

fn disabled_view() -> El {
    let cta = el()
        .key(KEY_CALENDAR_ENABLE_BTN)
        .px(10.0)
        .py(4.0)
        .radius(8.0)
        .fill(theme::notch::accent())
        .hover(theme::notch::accent_hover())
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SetCalendarEnabled(true), tx);
        })
        .child(
            text("Enable Calendar")
                .font(theme::body(10.5, 600.0))
                .color(theme::notch::on_accent())
                .single_line(),
        );

    col()
        .w_full()
        .h_full()
        .justify_center()
        .items_start()
        .gap(5.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icons::icon(
                    &icons::CALENDAR_ICON,
                    13.0,
                    theme::notch::ink_secondary(),
                ))
                .child(
                    text("Up Next")
                        .font(theme::heading(12.5, 650.0))
                        .color(theme::notch::ink_primary())
                        .single_line(),
                ),
        )
        .child(
            text("Events & reminders on demand")
                .font(theme::body(10.5, 400.0))
                .color(theme::notch::ink_tertiary())
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn request_access_view() -> El {
    let cta = el()
        .key(KEY_CALENDAR_REQUEST_BTN)
        .px(10.0)
        .py(4.0)
        .radius(8.0)
        .fill(theme::notch::accent())
        .hover(theme::notch::accent_hover())
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::CalendarAccessRequested, tx);
        })
        .child(
            text("Allow Access")
                .font(theme::body(10.5, 600.0))
                .color(theme::notch::on_accent())
                .single_line(),
        );

    col()
        .w_full()
        .h_full()
        .justify_center()
        .items_start()
        .gap(5.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icons::icon(
                    &icons::CALENDAR_ICON,
                    13.0,
                    theme::notch::ink_secondary(),
                ))
                .child(
                    text("Calendar & Reminders")
                        .font(theme::heading(12.5, 650.0))
                        .color(theme::notch::ink_primary())
                        .single_line(),
                ),
        )
        .child(
            text("Grant access to show your schedule")
                .font(theme::body(10.5, 400.0))
                .color(theme::notch::ink_tertiary())
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn denied_view() -> El {
    let cta = el()
        .key(KEY_CALENDAR_SETTINGS_BTN)
        .px(10.0)
        .py(4.0)
        .radius(8.0)
        .fill(theme::notch::surface_raised())
        .hover(theme::notch::ink_primary().alpha(0.13))
        .border(1.0, theme::notch::hairline())
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .on_press_tx(|_s: &mut NotchShellState, tx| {
            if tx.open_url(PRIVACY_CALENDARS_URL).is_err() {
                // Headless runtimes or restricted environments may not expose a URL opener.
            }
        })
        .child(
            text("Open Privacy Settings")
                .font(theme::body(10.5, 600.0))
                .color(theme::notch::ink_primary())
                .single_line(),
        );

    col()
        .key(KEY_CALENDAR_DENIED)
        .w_full()
        .h_full()
        .justify_center()
        .items_start()
        .gap(5.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icons::icon(
                    &icons::LOCK_ICON,
                    13.0,
                    theme::notch::status_sand(),
                ))
                .child(
                    text("Calendar Access Denied")
                        .font(theme::heading(12.0, 650.0))
                        .color(theme::notch::ink_primary())
                        .single_line(),
                ),
        )
        .child(
            text("Allow Glance in System Settings")
                .font(theme::body(10.5, 400.0))
                .color(theme::notch::ink_tertiary())
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn week_view(
    snapshot: Option<&CalendarWeekSnapshot>,
    selected_day: usize,
    week_offset_weeks: i32,
    now_secs: i64,
    motion: MotionSpec,
) -> El {
    let Some(snapshot) = snapshot else {
        return loading_view();
    };

    let selected_day = selected_day.min(DAYS_PER_WEEK - 1);
    let today_index = snapshot.today_index(now_secs);
    let selected_bucket = snapshot.day(selected_day);
    let selected_is_today = today_index == Some(selected_day);
    let item_count = selected_bucket.map_or(0, CalendarDayBucket::item_count);
    // Truncation belongs to the day it affects: a complete day never borrows another day's
    // dropped-row count. The week snapshot total stays available for the release gate.
    let truncated_items = selected_bucket.map_or(0, CalendarDayBucket::truncated_items);

    let title = match selected_bucket {
        Some(_) if selected_is_today => String::from("TODAY"),
        Some(bucket) => format!(
            "{} {}",
            bucket.weekday_label().to_uppercase(),
            bucket.date_label()
        ),
        None => String::from("TODAY"),
    };
    let count_label = if item_count == 0 {
        String::from("Clear")
    } else if truncated_items > 0 {
        format!("{item_count} · +{truncated_items}")
    } else if item_count == 1 {
        String::from("1 item")
    } else {
        format!("{item_count} items")
    };

    let header = row()
        .key(KEY_CALENDAR_HEADER)
        .w_full()
        .h(16.0)
        .px(4.0)
        .items_center()
        .gap(6.0)
        .child(
            text(title)
                .font(theme::body(9.5, 650.0).tracking(0.4))
                .color(theme::notch::ink_tertiary())
                .single_line(),
        )
        .child(spacer())
        .child(
            text(count_label)
                .key(KEY_CALENDAR_COUNT)
                .font(theme::number(9.5, 500.0))
                .color(theme::notch::ink_tertiary())
                .single_line(),
        )
        .child(today_button(selected_is_today && week_offset_weeks == 0));

    let body = match selected_bucket {
        Some(bucket) if !bucket.is_empty() => scroll_list(bucket, selected_is_today, now_secs),
        _ => empty_day_view(selected_is_today),
    };

    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(3.0)
        .child(header)
        .child(week_bar(
            snapshot,
            selected_day,
            today_index,
            week_offset_weeks,
            motion,
        ))
        .child(body)
}

fn loading_view() -> El {
    col()
        .w_full()
        .h_full()
        .justify_center()
        .items_start()
        .gap(3.0)
        .px(4.0)
        .child(
            text("Loading week…")
                .font(theme::heading(12.0, 650.0))
                .color(theme::notch::ink_secondary())
                .single_line(),
        )
        .child(
            text("Syncing events & reminders")
                .font(theme::body(10.5, 400.0))
                .color(theme::notch::ink_tertiary())
                .single_line(),
        )
}

fn week_bar(
    snapshot: &CalendarWeekSnapshot,
    selected_day: usize,
    today_index: Option<usize>,
    week_offset_weeks: i32,
    motion: MotionSpec,
) -> El {
    let mut days = row()
        .key(KEY_CALENDAR_WEEK_BAR)
        .grow(1.0)
        .min_w(0.0)
        .h(DAY_CHIP_HEIGHT)
        .items_center()
        .gap(1.0);

    for index in 0..DAYS_PER_WEEK {
        let Some(day) = snapshot.day(index) else {
            continue;
        };
        days = days.child(day_chip(
            index,
            day,
            index == selected_day,
            today_index == Some(index),
            motion,
        ));
    }

    row()
        .w_full()
        .h(DAY_CHIP_HEIGHT)
        .items_center()
        .gap(1.0)
        .child(week_arrow(
            KEY_CALENDAR_PREV_WEEK,
            true,
            week_offset_weeks.saturating_sub(1),
        ))
        .child(days)
        .child(week_arrow(
            KEY_CALENDAR_NEXT_WEEK,
            false,
            week_offset_weeks.saturating_add(1),
        ))
}

fn week_arrow(key: &'static str, previous: bool, week_offset: i32) -> El {
    let icon = if previous {
        &icons::CHEVRON_LEFT_ICON
    } else {
        &icons::CHEVRON_RIGHT_ICON
    };

    el().key(key)
        .size(15.0, DAY_CHIP_HEIGHT)
        .radius(8.0)
        .hover(theme::notch::surface_raised())
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .center()
        .on_press_tx(move |s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SelectCalendarWeek { week_offset }, tx);
            tx.scroll_to_y(KEY_CALENDAR_LIST, 0.0);
        })
        .child(icons::icon(icon, 9.0, theme::notch::ink_tertiary()))
}

fn day_chip(
    index: usize,
    day: &CalendarDayBucket,
    selected: bool,
    today: bool,
    motion: MotionSpec,
) -> El {
    let key = format!("calendar-day-{index}");
    let weekday_color = if selected {
        theme::notch::ink_primary()
    } else if today {
        theme::notch::status_sand()
    } else {
        theme::notch::ink_tertiary()
    };
    let date_color = if selected || today {
        theme::notch::ink_primary()
    } else {
        theme::notch::ink_secondary()
    };

    let mut content = col()
        .w_full()
        .h_full()
        .justify_center()
        .items_center()
        .gap(0.5)
        .child(
            text(day.weekday_label())
                .font(theme::body(7.5, 650.0).tracking(0.2))
                .color(weekday_color)
                .truncate(),
        )
        .child(
            text(day.date_label())
                .font(theme::number(
                    11.5,
                    if selected || today { 650.0 } else { 550.0 },
                ))
                .color(date_color)
                .truncate(),
        );

    if today {
        content = content.child(
            el().key(KEY_CALENDAR_TODAY_MARKER)
                .size(2.5, 2.5)
                .radius(1.25)
                .fill(theme::notch::status_sand()),
        );
    }

    let mut chip = el()
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .h(DAY_CHIP_HEIGHT)
        .radius(8.0)
        .hover(theme::notch::surface_raised())
        .motion(motion.calendar_selection)
        .press_scale(0.95)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SelectCalendarDay { index }, tx);
            tx.scroll_to_y(KEY_CALENDAR_LIST, 0.0);
        });

    if selected {
        chip = chip
            .fill(theme::notch::surface_raised())
            .border(1.0, theme::notch::hairline());
        content = content.child(
            el().key(KEY_CALENDAR_DAY_SELECTED)
                .w(12.0)
                .h(1.5)
                .radius(0.75)
                .fill(theme::notch::accent()),
        );
    }

    chip.child(content)
}

fn today_button(already_today: bool) -> El {
    let mut button = el()
        .key(KEY_CALENDAR_TODAY)
        .px(6.5)
        .py(2.5)
        .radius(8.0)
        .press_scale(0.95)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::CalendarToday, tx);
            tx.scroll_to_y(KEY_CALENDAR_LIST, 0.0);
        });

    if already_today {
        button = button.fill(theme::notch::surface_well());
    } else {
        button = button
            .fill(theme::notch::surface_raised())
            .hover(theme::notch::accent_wash(0.16))
            .border(1.0, theme::notch::hairline());
    }

    button.child(
        text("Today")
            .font(theme::body(9.5, 600.0))
            .color(if already_today {
                theme::notch::ink_tertiary()
            } else {
                theme::notch::ink_secondary()
            })
            .single_line(),
    )
}

fn scroll_list(day: &CalendarDayBucket, selected_is_today: bool, now_secs: i64) -> El {
    let mut list = col()
        .key(KEY_CALENDAR_LIST)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(8.0)
        .gap(1.0);

    for item in day.items() {
        list = list.child(item_row(
            item,
            day.utc_offset_secs(),
            now_secs,
            selected_is_today,
        ));
    }
    list
}

fn empty_day_view(selected_is_today: bool) -> El {
    let headline = if selected_is_today {
        "Nothing scheduled today"
    } else {
        "Nothing scheduled"
    };
    col()
        .key(KEY_CALENDAR_EMPTY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(6.0)
        .justify_center()
        .items_start()
        .gap(2.0)
        .child(
            text(headline)
                .font(theme::body(11.5, 600.0))
                .color(theme::notch::ink_secondary())
                .single_line(),
        )
        .child(
            text("Enjoy the space")
                .font(theme::body(9.5, 450.0))
                .color(theme::notch::ink_tertiary())
                .single_line(),
        )
}

fn item_row(
    item: &CalendarItem,
    utc_offset_secs: i32,
    now_secs: i64,
    selected_is_today: bool,
) -> El {
    let dot_tint = theme::harmonize_calendar_color(item.color);
    let time_str = item.time_label(utc_offset_secs);
    let row_key = format!("calendar-item-{}", item.id);

    match item.kind {
        CalendarItemKind::Event => {
            let active = selected_is_today && item.is_active_at(now_secs);
            let mut r = row()
                .key(row_key)
                .w_full()
                .h(ITEM_ROW_HEIGHT)
                .px(6.0)
                .radius(8.0)
                .items_center()
                .gap(7.0);

            if active {
                r = r
                    .fill(theme::notch::accent_wash(0.10))
                    .border(1.0, theme::notch::hairline());
            }

            // Refined 5.5 px editorial circular dot (never a thick left accent stripe).
            let dot = el().size(5.5, 5.5).radius(2.75).fill(dot_tint);

            let title = text(&item.title)
                .font(theme::body(11.5, if active { 600.0 } else { 500.0 }))
                .color(if active {
                    theme::notch::ink_primary()
                } else {
                    theme::notch::ink_primary().alpha(0.86)
                })
                .grow(1.0)
                .shrink()
                .truncate();

            r = r.child(dot).child(title);

            if active {
                r = r.child(
                    el().px(4.5)
                        .py(1.0)
                        .radius(4.0)
                        .fill(theme::notch::accent_wash(0.18))
                        .child(
                            text("NOW")
                                .font(theme::body(8.0, 650.0).tracking(0.3))
                                .color(theme::notch::accent())
                                .single_line(),
                        ),
                );
            }

            let time_el = text(time_str)
                .font(theme::number(9.5, 500.0))
                .color(if active {
                    theme::notch::ink_primary().alpha(0.86)
                } else {
                    theme::notch::ink_tertiary()
                })
                .single_line();

            r.child(time_el)
        }
        CalendarItemKind::Reminder { completed } => {
            let toggle_key = format!("calendar-reminder-toggle-{}", item.id);
            let item_id = item.id.clone();

            let checkbox = if completed {
                el().key(toggle_key)
                    .size(12.5, 12.5)
                    .radius(4.0)
                    .fill(dot_tint)
                    .center()
                    .child(icons::icon(
                        &icons::CHECK_ICON,
                        8.5,
                        theme::notch::on_accent(),
                    ))
            } else {
                el().key(toggle_key)
                    .size(12.5, 12.5)
                    .radius(4.0)
                    .border(1.35, dot_tint.alpha(0.88))
            };

            let mut title = text(&item.title)
                .font(theme::body(11.5, 500.0))
                .color(if completed {
                    theme::notch::ink_tertiary()
                } else {
                    theme::notch::ink_primary().alpha(0.88)
                })
                .grow(1.0)
                .shrink()
                .truncate();
            if completed && !item.title.is_empty() {
                title = title.strike(0, item.title.len(), Some(theme::notch::ink_tertiary()));
            }

            let time_el = text(time_str)
                .font(theme::number(9.5, 500.0))
                .color(if completed {
                    theme::notch::ink_tertiary().alpha(0.65)
                } else {
                    theme::notch::ink_tertiary()
                })
                .single_line();

            row()
                .key(row_key)
                .w_full()
                .h(ITEM_ROW_HEIGHT)
                .px(6.0)
                .radius(8.0)
                .hover(theme::notch::surface_raised())
                .press_scale(0.96)
                .cursor(Cursor::Pointer)
                .items_center()
                .gap(7.0)
                .on_press_tx(move |s: &mut NotchShellState, tx| {
                    s.dispatch(
                        PlatformEvent::ToggleReminder {
                            id: item_id.clone(),
                        },
                        tx,
                    );
                })
                .child(checkbox)
                .child(title)
                .child(time_el)
        }
    }
}
