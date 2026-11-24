//! Memoized Calendar & Reminders strip rendered in the right column of the expanded Home view.
//!
//! Uses `rune::memo` keyed on `(calendar.revision(), display_minute_bucket)` so unchanged
//! animation frames and unrelated commits skip building this subtree entirely (zero allocations),
//! with zero offscreen blurs and crisp native macOS typography.

use glance_core::calendar::{CalendarAuthStatus, CalendarColor, CalendarItem, CalendarItemKind};
use glance_core::platform::PlatformEvent;
use rune::color::srgb_decode;
use rune::{Color, Cursor, El, TextStyle, col, el, icon, memo, row, spacer, text};

use crate::icons;
use crate::notch_shell::NotchShellState;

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

/// Converts a compact 8-bit sRGB [`CalendarColor`] into Rune's linear sRGB [`Color`].
fn calendar_color_to_rune(c: CalendarColor) -> Color {
    Color {
        r: srgb_decode(f32::from(c.r) / 255.0),
        g: srgb_decode(f32::from(c.g) / 255.0),
        b: srgb_decode(f32::from(c.b) / 255.0),
        a: 1.0,
    }
}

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
        .fill(Color::WHITE.alpha(0.045))
        .border(1.0, Color::WHITE.alpha(0.07))
        .child(inner)
}

fn disabled_view() -> El {
    let cta = el()
        .key(KEY_CALENDAR_ENABLE_BTN)
        .px(10.0)
        .py(4.0)
        .radius(7.0)
        .fill(Color::WHITE.alpha(0.11))
        .hover(Color::WHITE.alpha(0.17))
        .border(1.0, Color::WHITE.alpha(0.12))
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SetCalendarEnabled(true), tx);
        })
        .child(
            text("Enable Calendar")
                .font(TextStyle::new(10.5, 600.0))
                .color(Color::WHITE.alpha(0.92))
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
                .child(icon(&icons::CALENDAR_ICON, 13.0).color(Color::WHITE.alpha(0.62)))
                .child(
                    text("Up Next")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(Color::WHITE.alpha(0.90))
                        .single_line(),
                ),
        )
        .child(
            text("Events & reminders on demand")
                .font(TextStyle::new(10.5, 400.0))
                .color(Color::WHITE.alpha(0.48))
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn request_access_view() -> El {
    let accent = calendar_color_to_rune(CalendarColor::DEFAULT_BLUE);
    let cta = el()
        .key(KEY_CALENDAR_REQUEST_BTN)
        .px(10.0)
        .py(4.0)
        .radius(7.0)
        .fill(accent.alpha(0.24))
        .hover(accent.alpha(0.36))
        .border(1.0, accent.alpha(0.45))
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::CalendarAccessRequested, tx);
        })
        .child(
            text("Allow Access")
                .font(TextStyle::new(10.5, 600.0))
                .color(Color::WHITE.alpha(0.96))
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
                .child(icon(&icons::CALENDAR_ICON, 13.0).color(accent))
                .child(
                    text("Calendar & Reminders")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(Color::WHITE.alpha(0.92))
                        .single_line(),
                ),
        )
        .child(
            text("Grant access to show today's schedule")
                .font(TextStyle::new(10.5, 400.0))
                .color(Color::WHITE.alpha(0.50))
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn denied_view() -> El {
    let amber = calendar_color_to_rune(CalendarColor::DEFAULT_ORANGE);
    let cta = el()
        .key(KEY_CALENDAR_SETTINGS_BTN)
        .px(10.0)
        .py(4.0)
        .radius(7.0)
        .fill(Color::WHITE.alpha(0.09))
        .hover(Color::WHITE.alpha(0.15))
        .border(1.0, Color::WHITE.alpha(0.11))
        .cursor(Cursor::Pointer)
        .on_press_tx(|_s: &mut NotchShellState, tx| {
            if tx.open_url(PRIVACY_CALENDARS_URL).is_err() {
                // Headless runtimes or restricted environments may not expose a URL opener.
            }
        })
        .child(
            text("Open Privacy Settings")
                .font(TextStyle::new(10.5, 600.0))
                .color(Color::WHITE.alpha(0.88))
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
                .child(icon(&icons::LOCK_ICON, 13.0).color(amber.alpha(0.85)))
                .child(
                    text("Calendar Access Denied")
                        .font(TextStyle::new(12.0, 600.0))
                        .color(Color::WHITE.alpha(0.90))
                        .single_line(),
                ),
        )
        .child(
            text("Allow Glance in System Settings")
                .font(TextStyle::new(10.5, 400.0))
                .color(Color::WHITE.alpha(0.48))
                .truncate(),
        )
        .child(el().pt(2.0).child(cta))
}

fn authorized_view(
    snapshot: Option<&glance_core::calendar::CalendarDaySnapshot>,
    now_secs: i64,
) -> El {
    let Some(snapshot) = snapshot else {
        return empty_view("Loading schedule...", "Syncing today's events");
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
                .font(TextStyle::new(9.5, 700.0))
                .color(Color::WHITE.alpha(0.46))
                .single_line(),
        )
        .child(spacer())
        .child(
            text(badge_text)
                .font(TextStyle::new(9.5, 500.0))
                .color(Color::WHITE.alpha(0.42))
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
                .font(TextStyle::new(9.5, 700.0))
                .color(Color::WHITE.alpha(0.46))
                .single_line(),
        )
        .child(spacer())
        .child(
            text("Clear")
                .font(TextStyle::new(9.5, 500.0))
                .color(Color::WHITE.alpha(0.38))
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
                .color(Color::WHITE.alpha(0.76))
                .single_line(),
        )
        .child(
            text(detail)
                .font(TextStyle::new(10.5, 400.0))
                .color(Color::WHITE.alpha(0.44))
                .single_line(),
        );

    col().w_full().h_full().gap(5.0).child(header).child(body)
}

fn item_row(item: &CalendarItem, utc_offset_secs: i32, now_secs: i64) -> El {
    let accent = calendar_color_to_rune(item.color);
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
                r = r.fill(Color::WHITE.alpha(0.065));
            }

            let bar = el().w(3.0).h(13.0).radius(1.5).fill(accent);

            let title = text(&item.title)
                .font(TextStyle::new(11.5, if active { 600.0 } else { 500.0 }))
                .color(Color::WHITE.alpha(if active { 0.96 } else { 0.88 }))
                .grow(1.0)
                .shrink()
                .truncate();

            let time_el = text(time_str)
                .font(TextStyle::new(10.0, 500.0))
                .color(if active {
                    accent.alpha(0.95)
                } else {
                    Color::WHITE.alpha(0.48)
                })
                .single_line();

            r.child(bar).child(title).child(time_el)
        }
        CalendarItemKind::Reminder { completed } => {
            let toggle_key = format!("calendar-reminder-toggle-{}", item.id);
            let item_id = item.id.clone();

            let checkbox = if completed {
                el().key(toggle_key)
                    .size(13.0, 13.0)
                    .radius(3.5)
                    .fill(accent)
                    .center()
                    .child(icon(&icons::CHECK_ICON, 9.0).color(Color::BLACK))
            } else {
                el().key(toggle_key)
                    .size(13.0, 13.0)
                    .radius(3.5)
                    .border(1.5, accent.alpha(0.90))
            };

            let mut title = text(&item.title)
                .font(TextStyle::new(11.5, 500.0))
                .color(Color::WHITE.alpha(if completed { 0.40 } else { 0.90 }))
                .grow(1.0)
                .shrink()
                .truncate();
            if completed && !item.title.is_empty() {
                title = title.strike(0, item.title.len(), Some(Color::WHITE.alpha(0.40)));
            }

            let time_el = text(time_str)
                .font(TextStyle::new(10.0, 500.0))
                .color(Color::WHITE.alpha(if completed { 0.30 } else { 0.48 }))
                .single_line();

            row()
                .key(row_key)
                .w_full()
                .h(24.0)
                .px(6.0)
                .radius(7.0)
                .hover(Color::WHITE.alpha(0.07))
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
