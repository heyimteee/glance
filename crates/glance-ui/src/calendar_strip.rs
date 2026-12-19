//! Memoized week Calendar & Reminders strip rendered in the right column of the expanded Home view.
//!
//! Uses `rune::memo` keyed on `(calendar.revision(), selected_day, display_minute_bucket)` so
//! unchanged animation frames and unrelated commits skip building this subtree entirely (zero
//! allocations), while day selection rebuilds exactly once. The selected day's complete schedule
//! lives in a bounded `El::scroll` viewport (zero offscreen layers, nonzero only for its axis).
//!
//! The pane is cardless: no fill, border or padding. A plain header, a thin week strip with
//! full-height page chevrons at its edges and a 1 px glacier underline / today dot, and agenda
//! rows separated by 1 px rules carry the layout.

use glance_core::calendar::{
    CalendarAuthStatus, CalendarDayBucket, CalendarItem, CalendarItemKind, CalendarWeekSnapshot,
    DAYS_PER_WEEK,
};
use glance_core::motion::MotionSpec;
use glance_core::platform::PlatformEvent;
use rune::{Color, Cursor, El, ScrollSpec, col, el, memo, row, spacer, text};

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

/// Left inset inside the authorized calendar view so its header, week bar and agenda rows sit
/// with fair breathing room off the Home pane's vertical hairline divider.
const WEEK_LEFT_INSET: f32 = 12.0;

const HEADER_HEIGHT: f32 = 20.0;
/// Compact week rule; leaves exactly three full 22 pt agenda rows in the 125 pt pane.
const WEEK_STRIP_HEIGHT: f32 = 29.0;
const ITEM_ROW_HEIGHT: f32 = 22.0;
const ITEM_TIME_WIDTH: f32 = 44.0;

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
        build_pane(state, now_secs, motion)
    })
}

fn build_pane(state: &NotchShellState, now_secs: i64, motion: MotionSpec) -> El {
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

    col().grow(1.0).shrink().h_full().min_w(0.0).child(inner)
}

fn text_button(key: &'static str, label: &'static str, palette: (rune::Color, rune::Color)) -> El {
    let (border, ink) = palette;
    el().key(key)
        .px(8.0)
        .py(3.0)
        .radius(5.0)
        .border(1.0, border)
        .hover(theme::notch::ink_primary().alpha(0.05))
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .child(
            text(label)
                .font(theme::body(9.5, 600.0))
                .color(ink)
                .single_line(),
        )
}

fn disabled_view() -> El {
    let cta = text_button(
        KEY_CALENDAR_ENABLE_BTN,
        "Enable Calendar",
        (theme::notch::accent().alpha(0.48), theme::notch::accent()),
    )
    .on_press_tx(|s: &mut NotchShellState, tx| {
        s.dispatch(PlatformEvent::SetCalendarEnabled(true), tx);
    });

    col()
        .w_full()
        .h_full()
        .justify_center()
        .items_center()
        .gap(5.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icons::icon(
                    &icons::CALENDAR_ICON,
                    12.0,
                    theme::notch::ink_secondary(),
                ))
                .child(
                    text("Up Next")
                        .font(theme::heading(13.5, 600.0))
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
        .child(cta)
}

fn request_access_view() -> El {
    let cta = text_button(
        KEY_CALENDAR_REQUEST_BTN,
        "Allow Access",
        (theme::notch::accent().alpha(0.48), theme::notch::accent()),
    )
    .on_press_tx(|s: &mut NotchShellState, tx| {
        s.dispatch(PlatformEvent::CalendarAccessRequested, tx);
    });

    col()
        .w_full()
        .h_full()
        .justify_center()
        .items_center()
        .gap(5.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icons::icon(
                    &icons::CALENDAR_ICON,
                    12.0,
                    theme::notch::ink_secondary(),
                ))
                .child(
                    text("Calendar & Reminders")
                        .font(theme::heading(13.5, 600.0))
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
        .child(cta)
}

fn denied_view() -> El {
    let cta = text_button(
        KEY_CALENDAR_SETTINGS_BTN,
        "Open Privacy Settings",
        (theme::notch::hairline(), theme::notch::ink_secondary()),
    )
    .on_press_tx(|_s: &mut NotchShellState, tx| {
        if tx.open_url(PRIVACY_CALENDARS_URL).is_err() {
            // Headless runtimes or restricted environments may not expose a URL opener.
        }
    });

    col()
        .key(KEY_CALENDAR_DENIED)
        .w_full()
        .h_full()
        .justify_center()
        .items_center()
        .gap(5.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icons::icon(
                    &icons::LOCK_ICON,
                    12.0,
                    theme::notch::status_sand(),
                ))
                .child(
                    text("Calendar Access Denied")
                        .font(theme::heading(13.5, 600.0))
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
        .child(cta)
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

    let kicker = if selected_is_today {
        String::from("TODAY")
    } else {
        selected_bucket
            .map(|bucket| bucket.weekday_label().to_uppercase())
            .unwrap_or_else(|| String::from("TODAY"))
    };
    let date_label = selected_bucket
        .map(CalendarDayBucket::date_label)
        .unwrap_or_default();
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
        .h(HEADER_HEIGHT)
        .items_center()
        .gap(5.0)
        .child(
            text(kicker)
                .font(theme::body(8.0, 600.0).tracking(0.6))
                .color(if selected_is_today {
                    theme::notch::accent()
                } else {
                    theme::notch::ink_tertiary()
                })
                .single_line(),
        )
        .child(
            text(date_label)
                .font(theme::body(12.0, 600.0))
                .color(theme::notch::ink_primary())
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
        .pl(WEEK_LEFT_INSET)
        .gap(3.0)
        .child(header)
        .child(week_bar(
            snapshot,
            selected_day,
            today_index,
            week_offset_weeks,
            motion,
        ))
        .child(el().w_full().h(1.0).fill(theme::notch::hairline()))
        .child(body)
}

fn loading_view() -> El {
    col()
        .w_full()
        .h_full()
        .justify_center()
        .items_start()
        .gap(3.0)
        .child(
            text("Loading week…")
                .font(theme::heading(13.0, 600.0))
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
        .w_full()
        .h(WEEK_STRIP_HEIGHT)
        .items_center()
        .gap(0.0)
        .child(week_arrow(
            KEY_CALENDAR_PREV_WEEK,
            true,
            week_offset_weeks.saturating_sub(1),
        ));

    for index in 0..DAYS_PER_WEEK {
        let Some(day) = snapshot.day(index) else {
            continue;
        };
        days = days.child(day_cell(
            index,
            day,
            index == selected_day,
            today_index == Some(index),
            motion,
        ));
    }

    days.child(week_arrow(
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
        .size(24.0, WEEK_STRIP_HEIGHT)
        .radius(7.0)
        .fill(theme::notch::ink_primary().alpha(0.05))
        .hover_fill(theme::notch::ink_primary().alpha(0.10))
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .center()
        .on_press_tx(move |s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SelectCalendarWeek { week_offset }, tx);
            tx.scroll_to_y(KEY_CALENDAR_LIST, 0.0);
        })
        .child(icons::icon(icon, 13.0, theme::notch::ink_secondary()))
}

fn day_cell(
    index: usize,
    day: &CalendarDayBucket,
    selected: bool,
    today: bool,
    motion: MotionSpec,
) -> El {
    let key = format!("calendar-day-{index}");
    let weekday_color = if selected {
        theme::notch::ink_secondary()
    } else if today {
        theme::notch::accent()
    } else {
        theme::notch::ink_tertiary()
    };
    let date_color = if selected || today {
        theme::notch::ink_primary()
    } else {
        theme::notch::ink_secondary()
    };

    let mut date_row = row().items_center().gap(2.5).child(
        text(day.date_label())
            .font(theme::number(
                11.0,
                if selected || today { 600.0 } else { 500.0 },
            ))
            .color(date_color)
            .single_line(),
    );
    if today {
        date_row = date_row.child(
            el().key(KEY_CALENDAR_TODAY_MARKER)
                .size(3.0, 3.0)
                .radius(1.5)
                .fill(theme::notch::accent()),
        );
    }

    let mut content = col()
        .w_full()
        .h_full()
        .justify_center()
        .items_center()
        .gap(1.0)
        .child(
            text(day.weekday_label())
                .font(theme::body(8.0, 500.0).tracking(0.3))
                .color(weekday_color)
                .truncate(),
        )
        .child(date_row);

    if selected {
        content = content.child(
            el().key(KEY_CALENDAR_DAY_SELECTED)
                .w(14.0)
                .h(1.0)
                .radius(0.5)
                .fill(theme::notch::accent()),
        );
    }

    el().key(key)
        .grow(1.0)
        .min_w(0.0)
        .h(WEEK_STRIP_HEIGHT)
        .hover(theme::notch::ink_primary().alpha(0.04))
        .motion(crate::to_rune_spring(motion.calendar_selection))
        .press_scale(0.97)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SelectCalendarDay { index }, tx);
            tx.scroll_to_y(KEY_CALENDAR_LIST, 0.0);
        })
        .child(content)
}

fn today_button(already_today: bool) -> El {
    let (fill, hover_fill, ink) = if already_today {
        (
            Color::TRANSPARENT,
            Color::TRANSPARENT,
            theme::notch::ink_tertiary(),
        )
    } else {
        (
            theme::notch::ink_primary().alpha(0.05),
            theme::notch::ink_primary().alpha(0.10),
            theme::notch::ink_secondary(),
        )
    };

    el().key(KEY_CALENDAR_TODAY)
        .px(7.0)
        .py(3.0)
        .radius(7.0)
        .fill(fill)
        .hover_fill(hover_fill)
        .press_scale(0.95)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::CalendarToday, tx);
            tx.scroll_to_y(KEY_CALENDAR_LIST, 0.0);
        })
        .child(
            text("Today")
                .font(theme::body(10.0, 500.0))
                .color(ink)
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
        .gap(0.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme::notch::hairline());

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
        .justify_center()
        .items_start()
        .gap(2.0)
        .child(
            text(headline)
                .font(theme::body(11.0, 500.0))
                .color(theme::notch::ink_secondary())
                .single_line(),
        )
        .child(
            text("Enjoy the space")
                .font(theme::body(9.5, 400.0))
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
    let time_str = item.start_time_label(utc_offset_secs);
    let row_key = format!("calendar-item-{}", item.id);
    let time_key = format!("calendar-time-{}", item.id);
    let title_key = format!("calendar-title-{}", item.id);

    match item.kind {
        CalendarItemKind::Event => {
            let active = selected_is_today && item.is_active_at(now_secs);
            let time_color = if active {
                theme::notch::ink_secondary()
            } else {
                theme::notch::ink_tertiary()
            };

            let time_el = text(time_str)
                .key(time_key)
                .font(theme::number(9.5, 500.0))
                .color(time_color)
                .w(ITEM_TIME_WIDTH)
                .truncate();

            let title = text(&item.title)
                .key(title_key)
                .font(theme::body(10.5, if active { 600.0 } else { 500.0 }))
                .color(if active {
                    theme::notch::ink_primary()
                } else {
                    theme::notch::ink_primary().alpha(0.88)
                })
                .grow(1.0)
                .shrink()
                .truncate();

            let mut r = row()
                .key(row_key)
                .w_full()
                .h(ITEM_ROW_HEIGHT)
                .items_center()
                .gap(5.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme::notch::hairline())
                .child(time_el);

            if active {
                r = r
                    .child(el().size(4.0, 4.0).radius(2.0).fill(theme::notch::accent()))
                    .child(title)
                    .child(
                        text("NOW")
                            .key(format!("calendar-now-{}", item.id))
                            .font(theme::body(8.0, 600.0).tracking(0.5))
                            .color(theme::notch::accent())
                            .single_line(),
                    );
            } else {
                r = r.child(title);
            }
            r
        }
        CalendarItemKind::Reminder { completed } => {
            let toggle_key = format!("calendar-reminder-toggle-{}", item.id);
            let item_id = item.id.clone();

            let checkbox = if completed {
                el().key(toggle_key)
                    .size(12.0, 12.0)
                    .radius(2.0)
                    .fill(theme::notch::ink_secondary())
                    .center()
                    .child(icons::icon(
                        &icons::CHECK_ICON,
                        8.0,
                        theme::notch::canvas_bg(),
                    ))
            } else {
                el().key(toggle_key)
                    .size(12.0, 12.0)
                    .radius(2.0)
                    .border(1.0, theme::notch::ink_tertiary().alpha(0.88))
            };

            let mut title = text(&item.title)
                .key(title_key)
                .font(theme::body(10.5, 500.0))
                .color(if completed {
                    theme::notch::ink_tertiary()
                } else {
                    theme::notch::ink_primary().alpha(0.90)
                })
                .grow(1.0)
                .shrink()
                .truncate();
            if completed && !item.title.is_empty() {
                title = title.strike(0, item.title.len(), Some(theme::notch::ink_tertiary()));
            }

            row()
                .key(row_key)
                .w_full()
                .h(ITEM_ROW_HEIGHT)
                .items_center()
                .gap(5.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme::notch::hairline())
                .hover(theme::notch::ink_primary().alpha(0.04))
                .press_scale(0.98)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut NotchShellState, tx| {
                    s.dispatch(
                        PlatformEvent::ToggleReminder {
                            id: item_id.clone(),
                        },
                        tx,
                    );
                })
                .child(
                    text(time_str)
                        .key(time_key)
                        .font(theme::number(9.5, 500.0))
                        .color(theme::notch::ink_tertiary())
                        .w(ITEM_TIME_WIDTH)
                        .truncate(),
                )
                .child(checkbox)
                .child(title)
        }
    }
}
