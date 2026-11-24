//! Pure, ultra-compact domain model for Glance's lazy Calendar & Reminders strip.
//!
//! Zero OS or EventKit dependencies; keeps a typical day's schedule well under 2 KB.

use std::cmp::Ordering;
use std::time::Duration;

use rune_core::machine::{Attempt, Effects, Seq};
use serde::{Deserialize, Serialize};

use crate::platform::{PlatformCommand, TimerKind};

/// Number of seconds in a nominal 24-hour day.
pub const SECONDS_PER_DAY: i64 = 86_400;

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
    pub fn time_label(&self, utc_offset_secs: i32) -> String {
        if self.is_all_day {
            return String::from("All day");
        }
        let (sh, sm) = local_hour_minute(self.start_epoch_secs, utc_offset_secs);
        if self.is_event() && self.end_epoch_secs > self.start_epoch_secs {
            let (eh, em) = local_hour_minute(self.end_epoch_secs, utc_offset_secs);
            format!("{sh:02}:{sm:02}\u{2013}{eh:02}:{em:02}")
        } else {
            format!("{sh:02}:{sm:02}")
        }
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
/// can never hot-spin at `Duration::ZERO`.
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

/// Compact, canonically sorted snapshot of today's calendar events and due reminders.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarDaySnapshot {
    /// Start of the local day represented by this snapshot (Unix epoch seconds).
    pub day_start_epoch_secs: i64,
    /// Exact Unix epoch seconds of the next local midnight (DST-aware when sourced from `NSCalendar`).
    pub next_midnight_epoch_secs: i64,
    /// Local UTC offset in seconds used for compact HH:MM display formatting.
    pub utc_offset_secs: i32,
    items: Vec<CalendarItem>,
}

impl CalendarDaySnapshot {
    /// Constructs a canonically sorted day snapshot from explicit day boundaries.
    pub fn new(
        day_start_epoch_secs: i64,
        next_midnight_epoch_secs: i64,
        utc_offset_secs: i32,
        mut items: Vec<CalendarItem>,
    ) -> Self {
        items.sort_by(canonical_item_order);
        items.shrink_to_fit();
        Self {
            day_start_epoch_secs,
            next_midnight_epoch_secs,
            utc_offset_secs,
            items,
        }
    }

    /// Constructs a day snapshot computing fixed-offset local day bounds from `now_epoch_secs`.
    pub fn from_epoch_and_offset(
        now_epoch_secs: i64,
        utc_offset_secs: i32,
        items: Vec<CalendarItem>,
    ) -> Self {
        let day_start = local_day_start_epoch_secs(now_epoch_secs, utc_offset_secs);
        Self::new(
            day_start,
            day_start + SECONDS_PER_DAY,
            utc_offset_secs,
            items,
        )
    }

    pub fn items(&self) -> &[CalendarItem] {
        &self.items
    }

    /// Iterates visible items for today's strip at `now_epoch_secs`:
    /// excludes timed events that already ended, while keeping all-day events,
    /// active/upcoming events, and due reminders.
    pub fn upcoming_items(&self, now_epoch_secs: i64) -> impl Iterator<Item = &CalendarItem> {
        self.items.iter().filter(move |item| match item.kind {
            CalendarItemKind::Event => item.is_all_day || item.end_epoch_secs > now_epoch_secs,
            CalendarItemKind::Reminder { .. } => true,
        })
    }

    /// Optimistically toggles a reminder's completion state, returning its new `completed` value.
    /// Returns `None` if `id` does not match a reminder.
    pub fn toggle_reminder(&mut self, id: &str) -> Option<bool> {
        let item = self.items.iter_mut().find(|i| i.id == id)?;
        match &mut item.kind {
            CalendarItemKind::Reminder { completed } => {
                *completed = !*completed;
                Some(*completed)
            }
            CalendarItemKind::Event => None,
        }
    }

    /// Explicitly sets a reminder's completion state (used for sync/rollback).
    /// Returns `true` if the state changed.
    pub fn set_reminder_completed(&mut self, id: &str, completed: bool) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        match &mut item.kind {
            CalendarItemKind::Reminder { completed: current } if *current != completed => {
                *current = completed;
                true
            }
            CalendarItemKind::Reminder { .. } | CalendarItemKind::Event => false,
        }
    }

    /// Remaining duration until the next local midnight rollover for this snapshot.
    ///
    /// Prefers the explicit DST-aware `next_midnight_epoch_secs` when still in the future,
    /// falling back to fixed-offset local midnight math otherwise.
    pub fn duration_until_midnight(&self, now_epoch_secs: i64) -> Duration {
        if self.next_midnight_epoch_secs > now_epoch_secs {
            let remaining = self.next_midnight_epoch_secs - now_epoch_secs;
            Duration::from_secs(remaining.max(1) as u64)
        } else {
            duration_until_next_midnight(now_epoch_secs, self.utc_offset_secs)
        }
    }

    /// Estimates dynamic heap memory owned by this snapshot (Vec backing buffer + strings).
    pub fn estimated_heap_bytes(&self) -> usize {
        let vec_buf = self.items.capacity() * std::mem::size_of::<CalendarItem>();
        let strings: usize = self
            .items
            .iter()
            .map(CalendarItem::estimated_heap_bytes)
            .sum();
        vec_buf + strings
    }
}

/// Lazy, event-driven state machine for Calendar & Reminders integration.
///
/// Never triggers EventKit initialization until Calendar is enabled AND first shown,
/// schedules at most one attempt-fenced midnight rollover wake (zero periodic polling),
/// and tracks a monotonic `revision` counter so `rune::memo` skips unchanged commits.
#[derive(Clone, Debug)]
pub struct CalendarState {
    enabled: bool,
    initialized: bool,
    auth_status: CalendarAuthStatus,
    snapshot: Option<CalendarDaySnapshot>,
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
            snapshot: None,
            revision: 0,
            midnight_seq: Seq::default(),
            pending_midnight: None,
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

    pub fn snapshot(&self) -> Option<&CalendarDaySnapshot> {
        self.snapshot.as_ref()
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
        snapshot: Option<CalendarDaySnapshot>,
    ) {
        self.enabled = auth_status != CalendarAuthStatus::Disabled;
        self.initialized = self.enabled;
        self.auth_status = auth_status;
        self.snapshot = snapshot;
        self.pending_midnight = None;
        let _ = self.midnight_seq.next();
        self.revision = self.revision.wrapping_add(1);
    }

    /// Invoked whenever the notch enters the Expanded phase; lazily initializes EventKit
    /// strictly on first show if Calendar is enabled.
    pub(crate) fn on_notch_expanded(&mut self) -> Effects<PlatformCommand> {
        if self.enabled && !self.initialized {
            self.initialized = true;
            Effects::one(PlatformCommand::InitCalendar)
        } else {
            Effects::none()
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

        self.auth_status = status;
        self.revision = self.revision.wrapping_add(1);

        match status {
            CalendarAuthStatus::Authorized => Effects::one(PlatformCommand::RefreshCalendar),
            CalendarAuthStatus::NotDetermined | CalendarAuthStatus::Denied => {
                self.snapshot = None;
                self.cancel_midnight_timer()
            }
            CalendarAuthStatus::Disabled => Effects::none(),
        }
    }

    pub(crate) fn on_updated(
        &mut self,
        snapshot: CalendarDaySnapshot,
        now_epoch_secs: i64,
    ) -> Effects<PlatformCommand> {
        if !self.enabled || self.auth_status != CalendarAuthStatus::Authorized {
            return Effects::none();
        }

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

    pub(crate) fn on_store_changed(&self) -> Effects<PlatformCommand> {
        if self.enabled && self.auth_status == CalendarAuthStatus::Authorized {
            Effects::one(PlatformCommand::RefreshCalendar)
        } else {
            Effects::none()
        }
    }

    pub(crate) fn on_midnight_fired(&mut self, attempt: Attempt) -> Effects<PlatformCommand> {
        if self.enabled
            && self.auth_status == CalendarAuthStatus::Authorized
            && self.pending_midnight == Some(attempt)
        {
            self.pending_midnight = None;
            Effects::one(PlatformCommand::RefreshCalendar)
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
}
