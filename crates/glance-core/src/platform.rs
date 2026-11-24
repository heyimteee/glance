use std::time::Duration;

use rune_core::machine::Attempt;

use crate::calendar::{CalendarAuthStatus, CalendarDaySnapshot};
use crate::display::DisplayGeometry;

/// Timer categories scheduled by the core notch state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimerKind {
    /// Hover-to-expand delay before opening the closed notch.
    HoverEnter,
    /// Grace delay after pointer leaves the expanded notch before collapsing.
    HoverLeave,
    /// One-shot midnight day-rollover wake to refresh today's Calendar & Reminders window.
    CalendarMidnightRollover,
}

/// Events entering Glance's core state machine across the `PlatformBridge` seam.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformEvent {
    /// Connected displays changed (startup snapshot or screen parameter notification).
    DisplaysChanged(Vec<DisplayGeometry>),
    /// Pointer entered the notch silhouette hit region.
    PointerEnteredNotch,
    /// Pointer left the notch silhouette hit region.
    PointerLeftNotch,
    /// Primary click inside the notch silhouette.
    NotchClicked,
    /// Escape key pressed while the notch is expanded.
    EscapePressed,
    /// A previously scheduled one-shot timer fired with its fencing [`Attempt`].
    TimerFired { kind: TimerKind, attempt: Attempt },
    /// Enables or disables lazy Calendar & Reminders integration.
    SetCalendarEnabled(bool),
    /// User clicked the permission prompt to request EventKit Calendar & Reminders access.
    CalendarAccessRequested,
    /// Host OS reported updated EventKit authorization status.
    CalendarAuthChanged(CalendarAuthStatus),
    /// Fresh today's Calendar & Reminders snapshot loaded off-thread.
    CalendarUpdated {
        snapshot: CalendarDaySnapshot,
        now_epoch_secs: i64,
    },
    /// EventKit emitted `EKEventStoreChangedNotification`.
    CalendarStoreChanged,
    /// User toggled a reminder's checkbox inline in the Calendar strip.
    ToggleReminder { id: String },
    /// EventKit failed to persist a reminder completion toggle; revert optimistic UI state.
    CalendarReminderSaveFailed {
        id: String,
        reverted_completed: bool,
    },
}

/// Commands emitted by Glance's core state machine across the `PlatformBridge` seam.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformCommand {
    /// Target the overlay at a specific macOS `CGDirectDisplayID` (`None` = primary display).
    SetOverlayDisplay { display_id: Option<u32> },
    /// Resize the overlay surface in logical points.
    ResizeOverlay { width: f32, height: f32 },
    /// Request non-activating keyboard delivery (`KeyPolicy::OnDemand`) so Escape collapses.
    RequestOverlayKeys,
    /// Schedule a one-shot attempt-fenced timer (zero polling when idle).
    ScheduleTimer {
        kind: TimerKind,
        attempt: Attempt,
        delay: Duration,
    },
    /// Cancel any pending timer of `kind`.
    CancelTimer { kind: TimerKind },
    /// Lazily check EventKit authorization status and initialize the store if already authorized.
    InitCalendar,
    /// Prompt the user for macOS EventKit Calendar & Reminders full access.
    RequestCalendarAccess,
    /// Query today's events & due reminders off the main thread.
    RefreshCalendar,
    /// Persist a reminder's toggled completion state in EventKit.
    SetReminderCompleted { id: String, completed: bool },
    /// Tear down EventKit store & observer when Calendar is disabled.
    ShutdownCalendar,
}

/// Primary OS seam between pure Glance state logic and native macOS platform adapters.
///
/// Production wires a macOS adapter (`glance-macos` + Rune `OverlayHandle`); automated
/// tests substitute [`FakePlatform`] so everything above this seam runs real and unmocked.
pub trait PlatformBridge {
    /// Captures the current display geometry list from the host OS.
    fn displays(&self) -> Vec<DisplayGeometry>;

    /// Executes a command produced by the core state machine.
    fn execute(&mut self, command: PlatformCommand);
}

/// Deterministic in-memory [`PlatformBridge`] adapter for automated testing.
#[derive(Clone, Debug, Default)]
pub struct FakePlatform {
    displays: Vec<DisplayGeometry>,
    commands: Vec<PlatformCommand>,
    pending_timers: Vec<(TimerKind, Attempt, Duration)>,
}

impl FakePlatform {
    pub fn new(displays: Vec<DisplayGeometry>) -> Self {
        Self {
            displays,
            commands: Vec::new(),
            pending_timers: Vec::new(),
        }
    }

    pub fn set_displays(&mut self, displays: Vec<DisplayGeometry>) {
        self.displays = displays;
    }

    pub fn commands(&self) -> &[PlatformCommand] {
        &self.commands
    }

    pub fn clear_commands(&mut self) {
        self.commands.clear();
    }

    pub fn pending_timers(&self) -> &[(TimerKind, Attempt, Duration)] {
        &self.pending_timers
    }

    pub fn pending_timer(&self, kind: TimerKind) -> Option<(Attempt, Duration)> {
        self.pending_timers
            .iter()
            .rev()
            .find(|(k, _, _)| *k == kind)
            .map(|(_, attempt, delay)| (*attempt, *delay))
    }

    /// Consumes a pending one-shot timer of `kind`, producing the `TimerFired` event that a
    /// real OS timer scheduler would deliver when its deadline expires.
    pub fn fire_timer(&mut self, kind: TimerKind) -> Option<PlatformEvent> {
        let idx = self
            .pending_timers
            .iter()
            .rposition(|(k, _, _)| *k == kind)?;
        let (_, attempt, _) = self.pending_timers.remove(idx);
        Some(PlatformEvent::TimerFired { kind, attempt })
    }
}

impl PlatformBridge for FakePlatform {
    fn displays(&self) -> Vec<DisplayGeometry> {
        self.displays.clone()
    }

    fn execute(&mut self, command: PlatformCommand) {
        match &command {
            PlatformCommand::ScheduleTimer {
                kind,
                attempt,
                delay,
            } => {
                self.pending_timers.retain(|(k, _, _)| k != kind);
                self.pending_timers.push((*kind, *attempt, *delay));
            }
            PlatformCommand::CancelTimer { kind } => {
                self.pending_timers.retain(|(k, _, _)| k != kind);
            }
            PlatformCommand::SetOverlayDisplay { .. }
            | PlatformCommand::ResizeOverlay { .. }
            | PlatformCommand::RequestOverlayKeys
            | PlatformCommand::InitCalendar
            | PlatformCommand::RequestCalendarAccess
            | PlatformCommand::RefreshCalendar
            | PlatformCommand::SetReminderCompleted { .. }
            | PlatformCommand::ShutdownCalendar => {}
        }
        self.commands.push(command);
    }
}
