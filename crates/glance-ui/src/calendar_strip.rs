//! Memoized Calendar & Reminders strip rendered in the right column of the expanded Home view.
//!
//! Uses `rune::memo` keyed on `(calendar.revision(), display_minute_bucket)` so unchanged
//! animation frames and unrelated commits skip building this subtree entirely (zero allocations),
//! with zero offscreen blurs and restrained editorial typography.

use glance_core::calendar::{CalendarAuthStatus, CalendarItem, CalendarItemKind};
use glance_core::platform::PlatformEvent;
use rune::{Cursor, El, TextStyle, col, el, memo, row, spacer, text};

use crate::notch_shell::NotchShellState;
use crate::{icons, theme};

/// Maximum rows displayed simultaneously inside the compact expanded Home card (`~117 pt` high).
pub const MAX_VISIBLE_ITEMS: usize = 3;

pub const KEY_CALENDAR_CARD: &str = "slot-calendar";
pub const KEY_CALENDAR_HEADER: &str = "calendar-header";
pub const KEY_CALENDAR_LIST: &str = "calendar-list";
pub const KEY_CALENDAR_EMPTY: &str = "calendar-empty";
pub const KEY_CALENDAR_ENABLE_BTN: &str = "calendar-enable";
pub const KEY_CALENDAR_REQUEST_BTN: &str = "calendar-request-access";
pub const KEY_CALENDAR_DENIED: &str = "calendar-denied";
pub const KEY_CALENDAR_SETTINGS_BTN: &str = "calendar-open-settings";

const PRIVACY_CALENDARS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";

/// Renders the right-column Calendar & Reminders strip inside the expanded Home view.
///
/// Wrapped in [`rune::memo`] keyed on the calendar state's monotonic revision counter and
/// current display minute bucket so unchanged commits incur zero rebuild allocations.
pub fn view(state: &NotchShellState) -> El {
    let cal = state.machine().calendar();
    let now_secs = state.calendar_now_epoch_secs();
    let memo_key = (cal.revision(), now_secs.div_euclid(60));

    memo(KEY_CALENDAR_CARD, memo_key, || build_card(state, now_secs))
}

fn build_card(state: &NotchShellState, now_secs: i64) -> El {
    let cal = state.machine().calendar();

    let inner = match cal.auth_status() {
        CalendarAuthStatus::Disabled => disabled_view(),
        CalendarAuthStatus::NotDetermined => request_access_view(),
        CalendarAuthStatus::Denied => denied_view(),
        CalendarAuthStatus::Authorized => authorized_view(cal.snapshot(), now_secs),
    };

    // Avoid `.clip_rounded()` here: children already use `.truncate()` / `.single_line()`
    // inside `px(12.0).py(9.0)` padding, and combining a rounded clip with child text clips
    // forces Rune to allocate per-frame `Rgba16Float` offscreen layers during spring motion.
    col()
        .grow(1.0)
        .shrink()
        .h_full()
        .px(12.0)
        .py(9.0)
        .radius(14.0)
        .continuous_corners()
        .fill(theme::notch_card_fill())
        .border_gradient(
            1.0,
            theme::border_specular_top(),
            theme::border_specular_bottom(),
        )
        .child(inner)
}

fn disabled_view() -> El {
    let cta = el()
        .key(KEY_CALENDAR_ENABLE_BTN)
        .px(10.0)
        .py(4.0)
        .radius(7.0)
        .fill(theme::surface_raised())
        .hover(theme::ink_primary().alpha(0.14))
        .border(1.0, theme::border_subtle())
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SetCalendarEnabled(true), tx);
        })
        .child(
            text("Enable Calendar")
                .font(TextStyle::new(10.5, 600.0))
                .color(theme::ink_primary())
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
                    theme::ink_secondary(),
                ))
                .child(
                    text("Up Next")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(theme::ink_primary())
                        .single_line(),
                ),
        )
        .child(
            text("Events & reminders on demand")
                .font(TextStyle::new(10.5, 400.0))
                .color(theme::ink_tertiary())
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn request_access_view() -> El {
    let cta = el()
        .key(KEY_CALENDAR_REQUEST_BTN)
        .px(10.0)
        .py(4.0)
        .radius(7.0)
        .fill(theme::accent_platinum())
        .hover(theme::ink_primary())
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::CalendarAccessRequested, tx);
        })
        .child(
            text("Allow Access")
                .font(TextStyle::new(10.5, 600.0))
                .color(theme::ink_inverse())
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
                    theme::ink_secondary(),
                ))
                .child(
                    text("Calendar & Reminders")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(theme::ink_primary())
                        .single_line(),
                ),
        )
        .child(
            text("Grant access to show today's schedule")
                .font(TextStyle::new(10.5, 400.0))
                .color(theme::ink_tertiary())
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn denied_view() -> El {
    let cta = el()
        .key(KEY_CALENDAR_SETTINGS_BTN)
        .px(10.0)
        .py(4.0)
        .radius(7.0)
        .fill(theme::surface_raised())
        .hover(theme::ink_primary().alpha(0.14))
        .border(1.0, theme::border_subtle())
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .on_press_tx(|_s: &mut NotchShellState, tx| {
            if tx.open_url(PRIVACY_CALENDARS_URL).is_err() {
                // Headless runtimes or restricted environments may not expose a URL opener.
            }
        })
        .child(
            text("Open Privacy Settings")
                .font(TextStyle::new(10.5, 600.0))
                .color(theme::ink_primary())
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
                .child(icons::icon(&icons::LOCK_ICON, 13.0, theme::status_sand()))
                .child(
                    text("Calendar Access Denied")
                        .font(TextStyle::new(12.0, 600.0))
                        .color(theme::ink_primary())
                        .single_line(),
                ),
        )
        .child(
            text("Allow Glance in System Settings")
                .font(TextStyle::new(10.5, 400.0))
                .color(theme::ink_tertiary())
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn authorized_view(
    snapshot: Option<&glance_core::calendar::CalendarDaySnapshot>,
    now_secs: i64,
) -> El {
    let Some(snapshot) = snapshot else {
        return empty_view("Loading schedule…", "Syncing today's events");
    };

    let visible_all: Vec<&CalendarItem> = snapshot.upcoming_items(now_secs).collect();
    if visible_all.is_empty() {
        return empty_view("No more events today", "You're all caught up");
    }

    let total = visible_all.len();
    let overflow = total.saturating_sub(MAX_VISIBLE_ITEMS);
    let badge_text = if overflow > 0 {
        format!("+{overflow} more")
    } else if total == 1 {
        String::from("1 item")
    } else {
        format!("{total} items")
    };

    let header = row()
        .key(KEY_CALENDAR_HEADER)
        .w_full()
        .h(14.0)
        .px(6.0)
        .items_center()
        .child(
            text("TODAY")
                .font(TextStyle::new(9.5, 650.0))
                .color(theme::ink_tertiary())
                .single_line(),
        )
        .child(spacer())
        .child(
            text(badge_text)
                .font(TextStyle::new(9.5, 500.0))
                .color(theme::ink_tertiary())
                .single_line(),
        );

    let mut list = col().key(KEY_CALENDAR_LIST).w_full().grow(1.0).gap(3.0);

    for item in visible_all.into_iter().take(MAX_VISIBLE_ITEMS) {
        list = list.child(item_row(item, snapshot.utc_offset_secs, now_secs));
    }

    col().w_full().h_full().gap(5.0).child(header).child(list)
}

fn empty_view(headline: &'static str, detail: &'static str) -> El {
    let header = row()
        .key(KEY_CALENDAR_HEADER)
        .w_full()
        .h(14.0)
        .px(6.0)
        .items_center()
        .child(
            text("TODAY")
                .font(TextStyle::new(9.5, 650.0))
                .color(theme::ink_tertiary())
                .single_line(),
        )
        .child(spacer())
        .child(
            text("Clear")
                .font(TextStyle::new(9.5, 500.0))
                .color(theme::ink_tertiary())
                .single_line(),
        );

    let body = col()
        .key(KEY_CALENDAR_EMPTY)
        .w_full()
        .grow(1.0)
        .px(6.0)
        .justify_center()
        .items_start()
        .gap(2.0)
        .child(
            text(headline)
                .font(TextStyle::new(12.0, 600.0))
                .color(theme::ink_secondary())
                .single_line(),
        )
        .child(
            text(detail)
                .font(TextStyle::new(10.5, 400.0))
                .color(theme::ink_tertiary())
                .single_line(),
        );

    col().w_full().h_full().gap(5.0).child(header).child(body)
}

fn item_row(item: &CalendarItem, utc_offset_secs: i32, now_secs: i64) -> El {
    let dot_tint = theme::harmonize_calendar_color(item.color);
    let time_str = item.time_label(utc_offset_secs);
    let row_key = format!("calendar-item-{}", item.id);

    match item.kind {
        CalendarItemKind::Event => {
            let active = item.is_active_at(now_secs);
            let mut r = row()
                .key(row_key)
                .w_full()
                .h(24.0)
                .px(6.0)
                .radius(7.0)
                .items_center()
                .gap(7.0);

            if active {
                r = r
                    .fill(theme::ink_primary().alpha(0.065))
                    .border(1.0, theme::ink_primary().alpha(0.11));
            }

            // Refined 5.5 px editorial circular dot (never a thick left accent stripe).
            let dot = el().size(5.5, 5.5).radius(2.75).fill(dot_tint);

            let title = text(&item.title)
                .font(TextStyle::new(11.5, if active { 600.0 } else { 500.0 }))
                .color(if active {
                    theme::ink_primary()
                } else {
                    theme::ink_primary().alpha(0.86)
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
                        .fill(theme::ink_primary().alpha(0.12))
                        .child(
                            text("NOW")
                                .font(TextStyle::new(8.0, 650.0))
                                .color(theme::ink_primary())
                                .single_line(),
                        ),
                );
            }

            let time_el = text(time_str)
                .font(TextStyle::new(10.0, 500.0))
                .color(if active {
                    theme::ink_primary().alpha(0.86)
                } else {
                    theme::ink_tertiary()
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
                    .radius(3.5)
                    .fill(dot_tint)
                    .center()
                    .child(icons::icon(&icons::CHECK_ICON, 8.5, theme::ink_inverse()))
            } else {
                el().key(toggle_key)
                    .size(12.5, 12.5)
                    .radius(3.5)
                    .border(1.35, dot_tint.alpha(0.88))
            };

            let mut title = text(&item.title)
                .font(TextStyle::new(11.5, 500.0))
                .color(if completed {
                    theme::ink_tertiary()
                } else {
                    theme::ink_primary().alpha(0.88)
                })
                .grow(1.0)
                .shrink()
                .truncate();
            if completed && !item.title.is_empty() {
                title = title.strike(0, item.title.len(), Some(theme::ink_tertiary()));
            }

            let time_el = text(time_str)
                .font(TextStyle::new(10.0, 500.0))
                .color(if completed {
                    theme::ink_tertiary().alpha(0.65)
                } else {
                    theme::ink_tertiary()
                })
                .single_line();

            row()
                .key(row_key)
                .w_full()
                .h(24.0)
                .px(6.0)
                .radius(7.0)
                .hover(theme::ink_primary().alpha(0.06))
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
