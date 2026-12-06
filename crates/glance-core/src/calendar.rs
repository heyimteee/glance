//! Pure, ultra-compact domain model for Glance's lazy week Calendar & Reminders strip.
//!
//! Zero OS or EventKit dependencies; keeps a typical week's schedule well under 8 KB.
//! Seven day buckets are grouped with the system calendar's explicit day boundaries, so DST
//! and non-local time zones are handled by the caller rather than by fixed 86,400-second math.

use std::cmp::Ordering;
use std::time::Duration;

use rune_core::machine::{Attempt, Effects, Seq};
use serde::{Deserialize, Serialize};

use crate::platform::{PlatformCommand, TimerKind};

/// Number of seconds in a nominal 24-hour day.
pub const SECONDS_PER_DAY: i64 = 86_400;

/// Number of day buckets in a loaded calendar week.
pub const DAYS_PER_WEEK: usize = 7;

/// Hard cap on item copies retained across a loaded week.
pub const MAX_WEEK_ITEMS: usize = 512;

/// Hard cap on item copies retained in one day bucket.
pub const MAX_ITEMS_PER_DAY: usize = 96;

/// Hard cap on dynamic heap bytes retained by a loaded week.
pub const MAX_WEEK_HEAP_BYTES: usize = 128 * 1024;

/// Permission & activation state for Calendar & Reminders integration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CalendarAuthStatus {
    /// Disabled by user preference; EventKit must never be instantiated.
    #[default]
    Disabled,
    /// Enabled, awaiting macOS EventKit permission grant.
    NotDetermined,
    /// Full access granted for Calendar/Reminders queries.
    Authorized,
    /// Denied, restricted, or missing bundle privacy usage descriptions.
    Denied,
}

/// Which calendar week a query targets.
///
/// `Today` follows the week containing now. `Offset` is a relative navigation whose absolute
/// boundaries only the platform calendar can resolve. `WeekStart` pins an exact week that is
/// already on screen, so a midnight or week boundary cannot silently select another week.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CalendarWeekRequest {
    /// The week containing today (the default view).
    #[default]
    Today,
    /// A week `n` weeks from the week containing today (`0` is the current week).
    Offset(i32),
    /// The exact week whose start is this Unix epoch second, as previously returned by the
    /// platform calendar.
    WeekStart(i64),
}

/// Compact 24-bit sRGB calendar accent color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CalendarColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl CalendarColor {
    pub const DEFAULT_BLUE: Self = Self::new(10, 132, 255);
    pub const DEFAULT_ORANGE: Self = Self::new(255, 159, 10);
    pub const DEFAULT_GREEN: Self = Self::new(48, 209, 88);
    pub const DEFAULT_PURPLE: Self = Self::new(191, 90, 242);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn to_rgba_f32(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            1.0,
        ]
    }
}

/// Distinguishes a scheduled calendar event from an inline-toggleable reminder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CalendarItemKind {
    Event,
    Reminder { completed: bool },
}

/// Compact value representation of a single calendar event or due reminder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarItem {
    pub id: String,
    pub calendar_id: String,
    pub title: String,
    pub color: CalendarColor,
    /// Unix epoch timestamp in seconds (for reminders, due timestamp).
    pub start_epoch_secs: i64,
    /// Unix epoch timestamp in seconds (for reminders, equals `start_epoch_secs`).
    pub end_epoch_secs: i64,
    pub is_all_day: bool,
    pub kind: CalendarItemKind,
    /// Local UTC offset at this event's start (or reminder's due instant) when known.
    ///
    /// Keeping the offset per item makes time labels correct on DST transition days, where the
    /// day bucket's start offset differs from the offset later in the day. `None` falls back to
    /// the bucket offset for deterministic scene/test snapshots.
    #[serde(default)]
    pub utc_offset_secs: Option<i32>,
}

impl CalendarItem {
    pub const fn is_event(&self) -> bool {
        matches!(self.kind, CalendarItemKind::Event)
    }

    pub const fn is_reminder(&self) -> bool {
        matches!(self.kind, CalendarItemKind::Reminder { .. })
    }

    pub const fn is_completed(&self) -> bool {
        matches!(self.kind, CalendarItemKind::Reminder { completed: true })
    }

    /// Returns `true` when an event is currently in progress at `now_epoch_secs`.
    pub const fn is_active_at(&self, now_epoch_secs: i64) -> bool {
        match self.kind {
            CalendarItemKind::Event => {
                self.start_epoch_secs <= now_epoch_secs && now_epoch_secs < self.end_epoch_secs
            }
            CalendarItemKind::Reminder { .. } => false,
        }
    }

    /// Formats a compact single-line time label (`"All day"`, `"10:00–10:30"`, or `"14:15"`).
    ///
    /// Prefers the item's own local offset (DST-aware, from EventKit) and falls back to
    /// `utc_offset_secs` for fixed-offset test/scene snapshots.
    pub fn time_label(&self, utc_offset_secs: i32) -> String {
        if self.is_all_day {
            return String::from("All day");
        }
        let offset = self.utc_offset_secs.unwrap_or(utc_offset_secs);
        let (sh, sm) = local_hour_minute(self.start_epoch_secs, offset);
        if self.is_event() && self.end_epoch_secs > self.start_epoch_secs {
            let (eh, em) = local_hour_minute(self.end_epoch_secs, offset);
            format!("{sh:02}:{sm:02}\u{2013}{eh:02}:{em:02}")
        } else {
            format!("{sh:02}:{sm:02}")
        }
    }

    /// Formats the agenda's clean start-only label (`"All day"`, `"10:00"`, or `"14:15"`).
    ///
    /// The expanded notch gives the agenda a fixed 44 pt time column; a start-only label keeps
    /// every row on one line without bleeding into the title. The full range remains available
    /// through [`Self::time_label`] for other surfaces.
    pub fn start_time_label(&self, utc_offset_secs: i32) -> String {
        if self.is_all_day {
            return String::from("All day");
        }
        let offset = self.utc_offset_secs.unwrap_or(utc_offset_secs);
        let (sh, sm) = local_hour_minute(self.start_epoch_secs, offset);
        format!("{sh:02}:{sm:02}")
    }

    fn estimated_heap_bytes(&self) -> usize {
        self.id.capacity() + self.calendar_id.capacity() + self.title.capacity()
    }
}

fn local_hour_minute(epoch_secs: i64, utc_offset_secs: i32) -> (u8, u8) {
    let local = epoch_secs + i64::from(utc_offset_secs);
    let secs_of_day = local.rem_euclid(SECONDS_PER_DAY);
    let hour = (secs_of_day / 3_600) as u8;
    let minute = ((secs_of_day % 3_600) / 60) as u8;
    (hour, minute)
}

/// Returns the local day's start Unix timestamp (`00:00:00` local time) for a fixed UTC offset.
pub const fn local_day_start_epoch_secs(now_epoch_secs: i64, utc_offset_secs: i32) -> i64 {
    let local = now_epoch_secs + utc_offset_secs as i64;
    let since_midnight = local.rem_euclid(SECONDS_PER_DAY);
    now_epoch_secs - since_midnight
}

/// Computes the exact remaining [`Duration`] until the next local midnight (`00:00:00`).
///
/// Always returns at least `1s` (and `86_400s` at exact midnight) so rollover scheduling
/// can never hot-spin at `Duration::ZERO`. Used only as a fallback when a snapshot's explicit
/// DST-aware next midnight is unavailable.
pub fn duration_until_next_midnight(now_epoch_secs: i64, utc_offset_secs: i32) -> Duration {
    let local = now_epoch_secs + i64::from(utc_offset_secs);
    let since_midnight = local.rem_euclid(SECONDS_PER_DAY);
    let remaining = SECONDS_PER_DAY - since_midnight;
    Duration::from_secs(remaining.max(1) as u64)
}

fn canonical_item_order(a: &CalendarItem, b: &CalendarItem) -> Ordering {
    // All-day items first, then chronological by start time, events before reminders at
    // identical start times, then shorter end time, alphabetical title, and stable ID.
    b.is_all_day
        .cmp(&a.is_all_day)
        .then_with(|| a.start_epoch_secs.cmp(&b.start_epoch_secs))
        .then_with(|| a.is_reminder().cmp(&b.is_reminder()))
        .then_with(|| a.end_epoch_secs.cmp(&b.end_epoch_secs))
        .then_with(|| a.title.cmp(&b.title))
        .then_with(|| a.id.cmp(&b.id))
}

/// Explicit local day boundaries and localized labels supplied by the macOS calendar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarDayBounds {
    /// Start of the local day (Unix epoch seconds), from `NSCalendar`.
    pub start_epoch_secs: i64,
    /// Start of the next local day (Unix epoch seconds); 23/25 hours on DST days.
    pub end_epoch_secs: i64,
    /// Local UTC offset for compact HH:MM formatting on this day.
    pub utc_offset_secs: i32,
    /// Localized short weekday label (`"Mon"`, `"lun."`, `"周一"`).
    pub weekday_label: String,
    /// Localized day-of-month label (`"24"`).
    pub date_label: String,
}

/// One canonically sorted day bucket in a loaded calendar week.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarDayBucket {
    start_epoch_secs: i64,
    end_epoch_secs: i64,
    utc_offset_secs: i32,
    weekday_label: String,
    date_label: String,
    items: Vec<CalendarItem>,
    /// Rows dropped from *this* day by the per-day/week caps.
    #[serde(default)]
    truncated_items: u32,
}

impl CalendarDayBucket {
    /// Builds a canonically sorted bucket from its explicit local boundaries.
    pub fn new(
        bounds: CalendarDayBounds,
        mut items: Vec<CalendarItem>,
        truncated_items: u32,
    ) -> Self {
        items.sort_by(canonical_item_order);
        items.shrink_to_fit();
        Self {
            start_epoch_secs: bounds.start_epoch_secs,
            end_epoch_secs: bounds.end_epoch_secs,
            utc_offset_secs: bounds.utc_offset_secs,
            weekday_label: bounds.weekday_label,
            date_label: bounds.date_label,
            items,
            truncated_items,
        }
    }

    pub const fn start_epoch_secs(&self) -> i64 {
        self.start_epoch_secs
    }

    pub const fn end_epoch_secs(&self) -> i64 {
        self.end_epoch_secs
    }

    pub const fn utc_offset_secs(&self) -> i32 {
        self.utc_offset_secs
    }

    pub fn weekday_label(&self) -> &str {
        &self.weekday_label
    }

    pub fn date_label(&self) -> &str {
        &self.date_label
    }

    pub fn items(&self) -> &[CalendarItem] {
        &self.items
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Number of rows dropped from this day by the bounded item/byte caps.
    ///
    /// Zero for a complete day. The strip uses this instead of the week total so a complete
    /// day can never display another day's `+N`.
    pub const fn truncated_items(&self) -> u32 {
        self.truncated_items
    }

    fn contains(&self, epoch_secs: i64) -> bool {
        self.start_epoch_secs <= epoch_secs && epoch_secs < self.end_epoch_secs
    }

    fn estimated_heap_bytes(&self) -> usize {
        let vec_buf = self.items.capacity() * std::mem::size_of::<CalendarItem>();
        let strings: usize = self
            .items
            .iter()
            .map(CalendarItem::estimated_heap_bytes)
            .sum();
        self.weekday_label.capacity() + self.date_label.capacity() + vec_buf + strings
    }
}

/// Bounded one-week Calendar & Reminders snapshot with seven local day buckets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarWeekSnapshot {
    /// Week offset relative to "now": `0` is the current week, `-1` the previous week.
    week_offset_weeks: i32,
    week_start_epoch_secs: i64,
    week_end_epoch_secs: i64,
    /// Exact Unix epoch seconds of the next local midnight (DST-aware, from `NSCalendar`).
    next_midnight_epoch_secs: i64,
    utc_offset_secs: i32,
    days: Vec<CalendarDayBucket>,
    truncated_items: u32,
}

impl CalendarWeekSnapshot {
    /// Groups `items` into seven explicit day buckets, applying the bounded item/byte caps.
    ///
    /// Events appear on every day bucket they overlap. Reminders appear on their due day;
    /// overdue reminders and reminders without a due date land on today when today is inside
    /// this week. The supplied bounds are expected to come from the system calendar.
    pub fn new(
        week_offset_weeks: i32,
        next_midnight_epoch_secs: i64,
        bounds: Vec<CalendarDayBounds>,
        items: Vec<CalendarItem>,
        now_epoch_secs: i64,
    ) -> Self {
        debug_assert_eq!(
            bounds.len(),
            DAYS_PER_WEEK,
            "a week must have seven day bounds"
        );
        let bounded_day_count = bounds.len().min(DAYS_PER_WEEK);

        let mut days: Vec<CalendarDayBucket> = Vec::with_capacity(DAYS_PER_WEEK);
        let week_start_epoch_secs = bounds.first().map_or(0, |bounds| bounds.start_epoch_secs);
        let week_end_epoch_secs = bounds
            .get(bounded_day_count.saturating_sub(1))
            .map_or(0, |bounds| bounds.end_epoch_secs);
        let utc_offset_secs = bounds.first().map_or(0, |bounds| bounds.utc_offset_secs);
        let today_index = bounds.iter().take(bounded_day_count).position(|day| {
            day.start_epoch_secs <= now_epoch_secs && now_epoch_secs < day.end_epoch_secs
        });

        // Index items into day buckets without cloning them up front, so a busy week costs
        // one copy of the EventKit payload plus only the rows that survive the caps.
        let mut day_indices: Vec<Vec<usize>> = (0..DAYS_PER_WEEK).map(|_| Vec::new()).collect();
        for (index, item) in items.iter().enumerate() {
            match item.kind {
                CalendarItemKind::Event => {
                    let start = item.start_epoch_secs;
                    let end = item.end_epoch_secs.max(start);
                    for (day_index, day) in bounds.iter().take(DAYS_PER_WEEK).enumerate() {
                        let overlaps = if end > start {
                            start < day.end_epoch_secs && end > day.start_epoch_secs
                        } else {
                            start >= day.start_epoch_secs && start < day.end_epoch_secs
                        };
                        if overlaps {
                            day_indices[day_index].push(index);
                        }
                    }
                }
                CalendarItemKind::Reminder { .. } => {
                    let due = item.start_epoch_secs;
                    if due < week_start_epoch_secs {
                        if let Some(today_index) = today_index {
                            day_indices[today_index].push(index);
                        }
                    } else if due >= week_end_epoch_secs {
                        // Due after this week (or a no-due fallback for another week).
                    } else if let Some(day_index) = bounds
                        .iter()
                        .take(DAYS_PER_WEEK)
                        .position(|day| day.start_epoch_secs <= due && due < day.end_epoch_secs)
                    {
                        day_indices[day_index].push(index);
                    }
                }
            }
        }

        for indices in &mut day_indices {
            indices.sort_by(|&a, &b| canonical_item_order(&items[a], &items[b]));
        }

        let mut retained_items = 0usize;
        let mut retained_bytes = std::mem::size_of::<CalendarWeekSnapshot>();
        let mut truncated_items = 0u32;

        for (day_index, day_bounds) in bounds.into_iter().take(bounded_day_count).enumerate() {
            retained_bytes +=
                day_bounds.weekday_label.capacity() + day_bounds.date_label.capacity();
            let mut day_items = Vec::new();
            let mut day_truncated_items = 0u32;
            for &item_index in &day_indices[day_index] {
                let item = &items[item_index];
                let item_bytes = std::mem::size_of::<CalendarItem>() + item.estimated_heap_bytes();
                if retained_items >= MAX_WEEK_ITEMS
                    || day_items.len() >= MAX_ITEMS_PER_DAY
                    || retained_bytes.saturating_add(item_bytes) > MAX_WEEK_HEAP_BYTES
                {
                    truncated_items = truncated_items.saturating_add(1);
                    day_truncated_items = day_truncated_items.saturating_add(1);
                    continue;
                }
                retained_items += 1;
                retained_bytes += item_bytes;
                day_items.push(item.clone());
            }
            days.push(CalendarDayBucket::new(
                day_bounds,
                day_items,
                day_truncated_items,
            ));
        }
        while days.len() < DAYS_PER_WEEK {
            days.push(CalendarDayBucket::default());
        }

        Self {
            week_offset_weeks,
            week_start_epoch_secs,
            week_end_epoch_secs,
            next_midnight_epoch_secs,
            utc_offset_secs,
            days,
            truncated_items,
        }
    }

    pub const fn week_offset_weeks(&self) -> i32 {
        self.week_offset_weeks
    }

    pub const fn week_start_epoch_secs(&self) -> i64 {
        self.week_start_epoch_secs
    }

    pub const fn week_end_epoch_secs(&self) -> i64 {
        self.week_end_epoch_secs
    }

    pub fn days(&self) -> &[CalendarDayBucket] {
        &self.days
    }

    pub fn day(&self, index: usize) -> Option<&CalendarDayBucket> {
        self.days.get(index)
    }

    pub fn items_for_day(&self, index: usize) -> &[CalendarItem] {
        self.days.get(index).map_or(&[], CalendarDayBucket::items)
    }

    /// Returns the day bucket containing `now_epoch_secs`, if this week contains it.
    pub fn today_index(&self, now_epoch_secs: i64) -> Option<usize> {
        self.days
            .iter()
            .position(|day| day.contains(now_epoch_secs))
    }

    pub const fn truncated_items(&self) -> u32 {
        self.truncated_items
    }

    pub fn is_empty(&self) -> bool {
        self.days.iter().all(CalendarDayBucket::is_empty)
    }

    /// Remaining duration until the next local midnight rollover.
    ///
    /// Prefers the explicit DST-aware next midnight; falls back to fixed-offset local midnight
    /// math with the today bucket's offset (or the first bucket's) when it is unavailable.
    pub fn duration_until_midnight(&self, now_epoch_secs: i64) -> Duration {
        if self.next_midnight_epoch_secs > now_epoch_secs {
            let remaining = self.next_midnight_epoch_secs - now_epoch_secs;
            Duration::from_secs(remaining.max(1) as u64)
        } else {
            let offset = self
                .today_index(now_epoch_secs)
                .and_then(|index| self.days.get(index))
                .map_or(self.utc_offset_secs, CalendarDayBucket::utc_offset_secs);
            duration_until_next_midnight(now_epoch_secs, offset)
        }
    }

    /// Optimistically toggles a reminder's completion state, returning its new `completed` value.
    /// Reminders live in one bucket per week; every matching copy is updated defensively.
    pub fn toggle_reminder(&mut self, id: &str) -> Option<bool> {
        let mut new_state = None;
        for day in &mut self.days {
            for item in &mut day.items {
                if item.id == id
                    && let CalendarItemKind::Reminder { completed } = &mut item.kind
                {
                    *completed = !*completed;
                    new_state.get_or_insert(*completed);
                }
            }
        }
        new_state
    }

    /// Explicitly sets a reminder's completion state (used for sync/rollback).
    pub fn set_reminder_completed(&mut self, id: &str, completed: bool) -> bool {
        let mut changed = false;
        for day in &mut self.days {
            for item in &mut day.items {
                if item.id == id
                    && let CalendarItemKind::Reminder { completed: current } = &mut item.kind
                    && *current != completed
                {
                    *current = completed;
                    changed = true;
                }
            }
        }
        changed
    }

    /// Estimates dynamic heap memory owned by this snapshot (day buckets + strings).
    pub fn estimated_heap_bytes(&self) -> usize {
        let vec_buf = self.days.capacity() * std::mem::size_of::<CalendarDayBucket>();
        vec_buf
            + self
                .days
                .iter()
                .map(CalendarDayBucket::estimated_heap_bytes)
                .sum::<usize>()
    }
}

/// Lazy, event-driven state machine for Calendar & Reminders integration.
///
/// Never triggers EventKit initialization until Calendar is enabled AND first shown,
/// loads one bounded week at a time, schedules at most one attempt-fenced midnight rollover
/// wake (zero periodic polling), and tracks a monotonic `revision` counter so `rune::memo`
/// skips unchanged commits. Selecting a day inside the loaded week only bumps `revision`.
#[derive(Clone, Debug)]
pub struct CalendarState {
    enabled: bool,
    initialized: bool,
    auth_status: CalendarAuthStatus,
    snapshot: Option<CalendarWeekSnapshot>,
    selected_day: usize,
    selection_follows_today: bool,
    /// The week the next refresh must load. Once the user navigates, this becomes the loaded
    /// week's absolute start so midnight keeps that week rather than re-resolving an offset.
    week_request: CalendarWeekRequest,
    /// Display label only: how far the loaded week is from the week containing today.
    week_offset_weeks: i32,
    now_epoch_secs: i64,
    revision: u64,
    midnight_seq: Seq,
    pending_midnight: Option<Attempt>,
}

impl Default for CalendarState {
    fn default() -> Self {
        Self::disabled()
    }
}

impl CalendarState {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            initialized: false,
            auth_status: CalendarAuthStatus::Disabled,
            snapshot: None,
            selected_day: 0,
            selection_follows_today: true,
            week_request: CalendarWeekRequest::Today,
            week_offset_weeks: 0,
            now_epoch_secs: 0,
            revision: 0,
            midnight_seq: Seq::default(),
            pending_midnight: None,
        }
    }

    /// Starts enabled from persisted config while remaining strictly uninitialized until first shown.
    pub fn enabled_lazy() -> Self {
        Self {
            enabled: true,
            initialized: false,
            auth_status: CalendarAuthStatus::NotDetermined,
            ..Self::disabled()
        }
    }

    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub const fn auth_status(&self) -> CalendarAuthStatus {
        self.auth_status
    }

    pub fn snapshot(&self) -> Option<&CalendarWeekSnapshot> {
        self.snapshot.as_ref()
    }

    /// Index (0 = week start) of the day whose schedule the strip renders.
    pub const fn selected_day(&self) -> usize {
        self.selected_day
    }

    /// Display label for the loaded week: `0` was the current week when it loaded, `-1` the
    /// previous week. The loaded week itself is identified by its absolute start, never by
    /// this label.
    pub const fn week_offset_weeks(&self) -> i32 {
        self.week_offset_weeks
    }

    /// Returns the selected day bucket in the loaded week, if one is available.
    pub fn selected_day_bucket(&self) -> Option<&CalendarDayBucket> {
        self.snapshot.as_ref()?.day(self.selected_day)
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub const fn has_pending_timer(&self) -> bool {
        self.pending_midnight.is_some()
    }

    /// Directly sets calendar state for deterministic headless `--scene` snapshots.
    pub fn set_for_scene(
        &mut self,
        auth_status: CalendarAuthStatus,
        snapshot: Option<CalendarWeekSnapshot>,
        now_epoch_secs: i64,
    ) {
        self.enabled = auth_status != CalendarAuthStatus::Disabled;
        self.initialized = self.enabled;
        self.auth_status = auth_status;
        self.now_epoch_secs = now_epoch_secs;
        self.week_offset_weeks = snapshot
            .as_ref()
            .map_or(0, CalendarWeekSnapshot::week_offset_weeks);
        self.week_request = snapshot
            .as_ref()
            .map_or(CalendarWeekRequest::Today, |snapshot| {
                if snapshot.today_index(now_epoch_secs).is_some() {
                    CalendarWeekRequest::Today
                } else {
                    CalendarWeekRequest::WeekStart(snapshot.week_start_epoch_secs())
                }
            });
        self.selected_day = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.today_index(now_epoch_secs))
            .unwrap_or(0);
        self.selection_follows_today = true;
        self.snapshot = snapshot;
        self.pending_midnight = None;
        let _ = self.midnight_seq.next();
        self.revision = self.revision.wrapping_add(1);
    }

    /// Selects a day directly for deterministic headless scenes (no EventKit work, no events).
    pub fn select_day_for_scene(&mut self, index: usize) {
        let index = index.min(DAYS_PER_WEEK - 1);
        if self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.day(index))
            .is_none()
        {
            return;
        }
        self.selected_day = index;
        self.selection_follows_today = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.today_index(self.now_epoch_secs))
            == Some(index);
        self.revision = self.revision.wrapping_add(1);
    }

    /// Invoked whenever the notch enters the Expanded phase; lazily initializes EventKit
    /// strictly on first show if Calendar is enabled.
    ///
    /// Every later expand while access is still missing re-reads TCC through a lightweight
    /// recheck, which is how a grant made in System Settings takes effect without a relaunch.
    pub(crate) fn on_notch_expanded(&mut self) -> Effects<PlatformCommand> {
        if !self.enabled {
            return Effects::none();
        }
        if !self.initialized {
            self.initialized = true;
            return Effects::one(PlatformCommand::InitCalendar);
        }
        if self.auth_status == CalendarAuthStatus::Authorized {
            // A store change can arrive while the notch is collapsed, and a notification can
            // be missed across sleep/wake. Every expand re-queries the week, not only the
            // first one or a missing snapshot: the store-change path coalesces bursts, but a
            // loaded week must never pin a stale schedule.
            Effects::one(self.refresh_command())
        } else {
            Effects::one(PlatformCommand::RecheckCalendarAuth)
        }
    }

    pub(crate) fn set_enabled(
        &mut self,
        enabled: bool,
        notch_expanded: bool,
    ) -> Effects<PlatformCommand> {
        if enabled == self.enabled {
            return Effects::none();
        }

        self.enabled = enabled;
        self.revision = self.revision.wrapping_add(1);

        if enabled {
            self.auth_status = CalendarAuthStatus::NotDetermined;
            self.week_request = CalendarWeekRequest::Today;
            self.week_offset_weeks = 0;
            self.selected_day = 0;
            self.selection_follows_today = true;
            if notch_expanded && !self.initialized {
                self.initialized = true;
                Effects::one(PlatformCommand::InitCalendar)
            } else {
                Effects::none()
            }
        } else {
            let was_initialized = self.initialized;
            self.initialized = false;
            self.auth_status = CalendarAuthStatus::Disabled;
            self.snapshot = None;
            self.week_request = CalendarWeekRequest::Today;
            self.week_offset_weeks = 0;
            self.selected_day = 0;
            self.selection_follows_today = true;
            let mut effects = self.cancel_midnight_timer();
            if was_initialized {
                effects.push(PlatformCommand::ShutdownCalendar);
            }
            effects
        }
    }

    pub(crate) fn on_access_requested(&mut self) -> Effects<PlatformCommand> {
        if !self.enabled {
            self.enabled = true;
            self.initialized = true;
            self.auth_status = CalendarAuthStatus::NotDetermined;
            self.revision = self.revision.wrapping_add(1);
            return Effects::one(PlatformCommand::RequestCalendarAccess);
        }

        if self.auth_status == CalendarAuthStatus::NotDetermined {
            self.initialized = true;
            Effects::one(PlatformCommand::RequestCalendarAccess)
        } else {
            Effects::none()
        }
    }

    pub(crate) fn on_auth_changed(
        &mut self,
        status: CalendarAuthStatus,
    ) -> Effects<PlatformCommand> {
        if !self.enabled {
            return Effects::none();
        }
        if status == CalendarAuthStatus::Disabled {
            return self.set_enabled(false, false);
        }

        // A passive status read while a prompt is settling can lag the real TCC state.
        // Once access is granted the strip must never fall back to "grant access".
        if self.auth_status == CalendarAuthStatus::Authorized
            && status == CalendarAuthStatus::NotDetermined
        {
            return Effects::none();
        }

        self.auth_status = status;
        self.revision = self.revision.wrapping_add(1);

        match status {
            CalendarAuthStatus::Authorized => Effects::one(self.refresh_command()),
            CalendarAuthStatus::NotDetermined | CalendarAuthStatus::Denied => {
                self.snapshot = None;
                self.selected_day = 0;
                self.selection_follows_today = true;
                self.week_request = CalendarWeekRequest::Today;
                self.week_offset_weeks = 0;
                self.cancel_midnight_timer()
            }
            CalendarAuthStatus::Disabled => Effects::none(),
        }
    }

    pub(crate) fn on_updated(
        &mut self,
        snapshot: CalendarWeekSnapshot,
        now_epoch_secs: i64,
    ) -> Effects<PlatformCommand> {
        if !self.enabled || self.auth_status != CalendarAuthStatus::Authorized {
            return Effects::none();
        }
        let target_matches = match self.week_request {
            // The default view only ever shows the calendar week that contains today.
            CalendarWeekRequest::Today => snapshot.today_index(now_epoch_secs).is_some(),
            // A navigation is resolved by the platform; accept the week it names.
            CalendarWeekRequest::Offset(offset) => snapshot.week_offset_weeks() == offset,
            // A pinned week keeps its absolute identity even when today moves into it.
            CalendarWeekRequest::WeekStart(start) => snapshot.week_start_epoch_secs() == start,
        };
        if !target_matches {
            // A stale week query finished after the user moved on; never replace the target.
            return Effects::none();
        }

        // A loaded week is no longer relative: pin its exact start so midnight, a store
        // change or a recheck all reload this week rather than re-resolving "today".
        self.week_request = CalendarWeekRequest::WeekStart(snapshot.week_start_epoch_secs());
        self.week_offset_weeks = snapshot.week_offset_weeks();
        self.now_epoch_secs = now_epoch_secs;
        if self.selection_follows_today
            && let Some(today_index) = snapshot.today_index(now_epoch_secs)
        {
            self.selected_day = today_index;
        }
        self.selected_day = self.selected_day.min(DAYS_PER_WEEK - 1);

        let delay = snapshot.duration_until_midnight(now_epoch_secs);
        self.snapshot = Some(snapshot);
        self.revision = self.revision.wrapping_add(1);

        let attempt = self.midnight_seq.next();
        self.pending_midnight = Some(attempt);
        Effects::one(PlatformCommand::ScheduleTimer {
            kind: TimerKind::CalendarMidnightRollover,
            attempt,
            delay,
        })
    }

    /// Selects a day inside the loaded week; emits zero EventKit work.
    pub(crate) fn on_select_day(&mut self, index: usize) -> Effects<PlatformCommand> {
        if !self.enabled || self.auth_status != CalendarAuthStatus::Authorized {
            return Effects::none();
        }
        let Some(snapshot) = &self.snapshot else {
            return Effects::none();
        };
        if index >= DAYS_PER_WEEK || index == self.selected_day {
            return Effects::none();
        }

        self.selected_day = index;
        self.selection_follows_today = snapshot.today_index(self.now_epoch_secs) == Some(index);
        self.revision = self.revision.wrapping_add(1);
        Effects::none()
    }

    /// Loads the week at `week_offset` (0 = current week) with one EventKit week query.
    pub(crate) fn on_select_week(&mut self, week_offset: i32) -> Effects<PlatformCommand> {
        if !self.enabled || self.auth_status != CalendarAuthStatus::Authorized {
            return Effects::none();
        }
        let week_offset = week_offset.clamp(-52, 52);
        if week_offset == self.week_offset_weeks {
            return Effects::none();
        }

        self.week_request = CalendarWeekRequest::Offset(week_offset);
        self.week_offset_weeks = week_offset;
        self.selection_follows_today = false;
        self.revision = self.revision.wrapping_add(1);
        Effects::one(self.refresh_command())
    }

    /// Returns to the current week and selects today without a redundant EventKit query.
    pub(crate) fn on_return_to_today(&mut self) -> Effects<PlatformCommand> {
        if !self.enabled || self.auth_status != CalendarAuthStatus::Authorized {
            return Effects::none();
        }

        let already_current = self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.week_offset_weeks() == 0 && snapshot.today_index(self.now_epoch_secs).is_some()
        });
        // Once a week is on screen it stays anchored, including the current week; only an
        // empty state needs the platform to resolve "today" again.
        self.week_request = if already_current {
            self.snapshot
                .as_ref()
                .map_or(CalendarWeekRequest::Today, |snapshot| {
                    CalendarWeekRequest::WeekStart(snapshot.week_start_epoch_secs())
                })
        } else {
            CalendarWeekRequest::Today
        };
        self.week_offset_weeks = 0;
        self.selection_follows_today = true;
        self.revision = self.revision.wrapping_add(1);

        if let Some(snapshot) = &self.snapshot
            && snapshot.week_offset_weeks() == 0
            && let Some(today_index) = snapshot.today_index(self.now_epoch_secs)
        {
            self.selected_day = today_index;
        }

        if already_current {
            Effects::none()
        } else {
            Effects::one(self.refresh_command())
        }
    }

    /// Collapse is not a calendar navigation: the next open always starts on the current
    /// week, so a week the user browsed away from never outlives the open notch.
    pub(crate) fn on_notch_collapsed(&mut self) {
        if !self.enabled {
            return;
        }
        self.week_request = CalendarWeekRequest::Today;
        self.week_offset_weeks = 0;
        self.selection_follows_today = true;
        let today_index = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.today_index(self.now_epoch_secs));
        if let Some(today_index) = today_index {
            self.selected_day = today_index;
        } else {
            // A navigated week is not a valid default view; show loading until the current
            // week arrives instead of briefly rendering another week.
            self.snapshot = None;
            self.selected_day = 0;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn on_store_changed(&self) -> Effects<PlatformCommand> {
        if !self.enabled {
            return Effects::none();
        }
        if self.auth_status == CalendarAuthStatus::Authorized {
            Effects::one(self.refresh_command())
        } else {
            // EventKit can emit a change notification as the grant commits; re-read TCC so
            // the first authorized week loads without waiting for another expand.
            Effects::one(PlatformCommand::RecheckCalendarAuth)
        }
    }

    pub(crate) fn on_midnight_fired(&mut self, attempt: Attempt) -> Effects<PlatformCommand> {
        if self.enabled
            && self.auth_status == CalendarAuthStatus::Authorized
            && self.pending_midnight == Some(attempt)
        {
            self.pending_midnight = None;
            Effects::one(self.refresh_command())
        } else {
            Effects::none()
        }
    }

    pub(crate) fn on_toggle_reminder(&mut self, id: String) -> Effects<PlatformCommand> {
        if !self.enabled || self.auth_status != CalendarAuthStatus::Authorized {
            return Effects::none();
        }
        let Some(snapshot) = &mut self.snapshot else {
            return Effects::none();
        };
        let Some(completed) = snapshot.toggle_reminder(&id) else {
            return Effects::none();
        };
        self.revision = self.revision.wrapping_add(1);
        Effects::one(PlatformCommand::SetReminderCompleted { id, completed })
    }

    pub(crate) fn on_reminder_save_failed(&mut self, id: &str, reverted_completed: bool) {
        if let Some(snapshot) = &mut self.snapshot
            && snapshot.set_reminder_completed(id, reverted_completed)
        {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(crate) fn cancel_midnight_timer(&mut self) -> Effects<PlatformCommand> {
        if self.pending_midnight.take().is_some() {
            let _ = self.midnight_seq.next();
            Effects::one(PlatformCommand::CancelTimer {
                kind: TimerKind::CalendarMidnightRollover,
            })
        } else {
            Effects::none()
        }
    }

    fn refresh_command(&self) -> PlatformCommand {
        PlatformCommand::RefreshCalendar {
            week: self.week_request,
        }
    }
}
