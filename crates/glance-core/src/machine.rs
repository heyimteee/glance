use std::time::Duration;

use rune_core::machine::{Attempt, Effects, Seq};

use crate::calendar::CalendarState;
use crate::config::AppConfig;
use crate::display::{DisplayGeometry, NotchDimensions, NotchGeometry};
use crate::platform::{
    PlatformBridge, PlatformCommand, PlatformEvent, SettingsTab, TimerKind, TrayAction,
};

/// High-level visual phase of the notch shell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotchPhase {
    #[default]
    Closed,
    Expanded,
}

/// Configurable interaction timings for the notch shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotchConfig {
    /// Delay before hovering the closed notch triggers expansion.
    pub hover_delay: Duration,
    /// Grace period after the pointer leaves the expanded notch before collapsing.
    pub leave_delay: Duration,
}

impl Default for NotchConfig {
    fn default() -> Self {
        Self {
            hover_delay: Duration::from_millis(250),
            leave_delay: Duration::from_millis(300),
        }
    }
}

/// Pure, allocation-minimal state machine driving the notch shell lifecycle.
///
/// All delayed hover/leave transitions are fenced with [`rune_core::machine::Attempt`]
/// tokens from [`Seq`] so stale timer completions can never mutate state out of order,
/// and zero timers remain active while the notch is idle.
#[derive(Clone, Debug)]
pub struct NotchMachine {
    app_config: AppConfig,
    phase: NotchPhase,
    hovered: bool,
    active_display: Option<DisplayGeometry>,
    geometry: NotchGeometry,
    hover_enter_seq: Seq,
    pending_hover_enter: Option<Attempt>,
    hover_leave_seq: Seq,
    pending_hover_leave: Option<Attempt>,
    calendar: CalendarState,
}

impl NotchMachine {
    pub fn new(config: NotchConfig) -> Self {
        Self::with_geometry(config, NotchGeometry::fallback())
    }

    pub fn with_geometry(config: NotchConfig, geometry: NotchGeometry) -> Self {
        let app_config = AppConfig {
            hover_delay_ms: u64::try_from(config.hover_delay.as_millis()).unwrap_or(u64::MAX),
            leave_delay_ms: u64::try_from(config.leave_delay.as_millis()).unwrap_or(u64::MAX),
            ..AppConfig::default()
        };
        Self::from_app_config(app_config, geometry)
    }

    pub fn from_app_config(app_config: AppConfig, geometry: NotchGeometry) -> Self {
        let calendar = if app_config.calendar_enabled {
            CalendarState::enabled_lazy()
        } else {
            CalendarState::disabled()
        };
        Self {
            app_config,
            phase: NotchPhase::Closed,
            hovered: false,
            active_display: None,
            geometry,
            hover_enter_seq: Seq::default(),
            pending_hover_enter: None,
            hover_leave_seq: Seq::default(),
            pending_hover_leave: None,
            calendar,
        }
    }

    pub const fn config(&self) -> NotchConfig {
        self.app_config.notch_config()
    }

    pub fn set_config(&mut self, config: NotchConfig) {
        self.app_config.hover_delay_ms =
            u64::try_from(config.hover_delay.as_millis()).unwrap_or(u64::MAX);
        self.app_config.leave_delay_ms =
            u64::try_from(config.leave_delay.as_millis()).unwrap_or(u64::MAX);
    }

    pub const fn app_config(&self) -> &AppConfig {
        &self.app_config
    }

    pub const fn phase(&self) -> NotchPhase {
        self.phase
    }

    pub const fn is_expanded(&self) -> bool {
        matches!(self.phase, NotchPhase::Expanded)
    }

    pub const fn is_hovered(&self) -> bool {
        self.hovered
    }

    pub const fn has_pending_timers(&self) -> bool {
        self.pending_hover_enter.is_some()
            || self.pending_hover_leave.is_some()
            || self.calendar.has_pending_timer()
    }

    pub const fn calendar(&self) -> &CalendarState {
        &self.calendar
    }

    pub fn calendar_mut(&mut self) -> &mut CalendarState {
        &mut self.calendar
    }

    pub const fn geometry(&self) -> NotchGeometry {
        self.geometry
    }

    pub fn active_display(&self) -> Option<&DisplayGeometry> {
        self.active_display.as_ref()
    }

    pub const fn dimensions(&self) -> NotchDimensions {
        match self.phase {
            NotchPhase::Closed => NotchDimensions::closed(self.geometry),
            NotchPhase::Expanded => NotchDimensions::expanded(),
        }
    }

    /// Directly forces phase for deterministic headless scenes (`--scene`), clearing any
    /// in-flight timers cleanly.
    pub fn set_phase_for_scene(&mut self, phase: NotchPhase) {
        self.phase = phase;
        self.pending_hover_enter = None;
        self.pending_hover_leave = None;
        let _ = self.hover_enter_seq.next();
        let _ = self.hover_leave_seq.next();
    }

    /// Applies one [`PlatformEvent`] and returns the ordered inline [`Effects`] to execute.
    pub fn handle(&mut self, event: PlatformEvent) -> Effects<PlatformCommand> {
        match event {
            PlatformEvent::DisplaysChanged(displays) => self.on_displays_changed(displays),
            PlatformEvent::PointerEnteredNotch => self.on_pointer_entered(),
            PlatformEvent::PointerLeftNotch => self.on_pointer_left(),
            PlatformEvent::NotchClicked => self.on_clicked(),
            PlatformEvent::EscapePressed => self.on_escape(),
            PlatformEvent::TimerFired { kind, attempt } => self.on_timer_fired(kind, attempt),
            PlatformEvent::TrayAction(action) => self.on_tray_action(action),
            PlatformEvent::ConfigUpdated(config) => self.on_config_updated(*config),
            PlatformEvent::SetCalendarEnabled(enabled) => {
                self.app_config.calendar_enabled = enabled;
                self.calendar.set_enabled(enabled, self.is_expanded())
            }
            PlatformEvent::CalendarAccessRequested => {
                self.app_config.calendar_enabled = true;
                self.calendar.on_access_requested()
            }
            PlatformEvent::CalendarAuthChanged(status) => self.calendar.on_auth_changed(status),
            PlatformEvent::CalendarUpdated {
                snapshot,
                now_epoch_secs,
            } => self.calendar.on_updated(snapshot, now_epoch_secs),
            PlatformEvent::CalendarStoreChanged => self.calendar.on_store_changed(),
            PlatformEvent::ToggleReminder { id } => self.calendar.on_toggle_reminder(id),
            PlatformEvent::CalendarReminderSaveFailed {
                id,
                reverted_completed,
            } => {
                self.calendar
                    .on_reminder_save_failed(&id, reverted_completed);
                Effects::none()
            }
        }
    }

    fn on_displays_changed(&mut self, displays: Vec<DisplayGeometry>) -> Effects<PlatformCommand> {
        let prev_id = self.active_display.as_ref().map(|d| d.display_id);
        let selected = displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| displays.first())
            .cloned();

        self.geometry = selected
            .as_ref()
            .map(NotchGeometry::from_display)
            .unwrap_or_else(NotchGeometry::fallback);
        let next_id = selected.as_ref().map(|d| d.display_id);
        self.active_display = selected;

        if next_id.is_some() && next_id != prev_id {
            Effects::one(PlatformCommand::SetOverlayDisplay {
                display_id: next_id,
            })
        } else {
            Effects::none()
        }
    }

    fn on_pointer_entered(&mut self) -> Effects<PlatformCommand> {
        self.hovered = true;
        match self.phase {
            NotchPhase::Closed => {
                let hover_delay = self.config().hover_delay;
                if hover_delay.is_zero() {
                    self.expand()
                } else {
                    let attempt = self.hover_enter_seq.next();
                    self.pending_hover_enter = Some(attempt);
                    Effects::one(PlatformCommand::ScheduleTimer {
                        kind: TimerKind::HoverEnter,
                        attempt,
                        delay: hover_delay,
                    })
                }
            }
            NotchPhase::Expanded => self.cancel_hover_leave(),
        }
    }

    fn on_pointer_left(&mut self) -> Effects<PlatformCommand> {
        self.hovered = false;
        match self.phase {
            NotchPhase::Closed => self.cancel_hover_enter(),
            NotchPhase::Expanded => {
                let leave_delay = self.config().leave_delay;
                if leave_delay.is_zero() {
                    self.collapse()
                } else {
                    let attempt = self.hover_leave_seq.next();
                    self.pending_hover_leave = Some(attempt);
                    Effects::one(PlatformCommand::ScheduleTimer {
                        kind: TimerKind::HoverLeave,
                        attempt,
                        delay: leave_delay,
                    })
                }
            }
        }
    }

    fn on_clicked(&mut self) -> Effects<PlatformCommand> {
        match self.phase {
            NotchPhase::Closed => self.expand(),
            NotchPhase::Expanded => self.collapse(),
        }
    }

    fn on_escape(&mut self) -> Effects<PlatformCommand> {
        match self.phase {
            NotchPhase::Closed => Effects::none(),
            NotchPhase::Expanded => self.collapse(),
        }
    }

    fn on_tray_action(&mut self, action: TrayAction) -> Effects<PlatformCommand> {
        match action {
            TrayAction::ToggleGlance => self.on_clicked(),
            TrayAction::OpenSettings => Effects::one(PlatformCommand::OpenSettings {
                tab: SettingsTab::General,
            }),
            TrayAction::OpenMemoryMonitor => Effects::one(PlatformCommand::OpenSettings {
                tab: SettingsTab::MemoryAndPerformance,
            }),
            TrayAction::ToggleExcludeFromCapture => {
                let excluded = !self.app_config.exclude_from_capture;
                self.app_config.exclude_from_capture = excluded;
                Effects::two(
                    PlatformCommand::SetExcludeFromCapture { excluded },
                    PlatformCommand::SaveConfig(Box::new(self.app_config.clone())),
                )
            }
            TrayAction::Quit => {
                let mut effects = self.cancel_hover_enter();
                effects.extend(self.cancel_hover_leave());
                effects.extend(self.calendar.cancel_midnight_timer());
                effects.push(PlatformCommand::QuitApp);
                effects
            }
        }
    }

    fn on_config_updated(&mut self, next: AppConfig) -> Effects<PlatformCommand> {
        if next == self.app_config {
            return Effects::none();
        }

        let exclude_changed = next.exclude_from_capture != self.app_config.exclude_from_capture;
        let tray_visible_changed = next.show_menu_bar_icon != self.app_config.show_menu_bar_icon;
        let calendar_changed = next.calendar_enabled != self.app_config.calendar_enabled;
        let excluded = next.exclude_from_capture;
        let visible = next.show_menu_bar_icon;
        let calendar_enabled = next.calendar_enabled;

        self.app_config = next;

        let mut effects = Effects::none();
        if exclude_changed {
            effects.push(PlatformCommand::SetExcludeFromCapture { excluded });
        }
        if tray_visible_changed {
            effects.push(PlatformCommand::SetMenuBarIconVisible { visible });
        }
        if calendar_changed {
            effects.extend(
                self.calendar
                    .set_enabled(calendar_enabled, self.is_expanded()),
            );
        }
        effects.push(PlatformCommand::SaveConfig(Box::new(
            self.app_config.clone(),
        )));
        effects
    }

    fn on_timer_fired(&mut self, kind: TimerKind, attempt: Attempt) -> Effects<PlatformCommand> {
        match kind {
            TimerKind::HoverEnter => {
                if self.phase == NotchPhase::Closed
                    && self.hovered
                    && self.pending_hover_enter == Some(attempt)
                {
                    self.pending_hover_enter = None;
                    self.phase = NotchPhase::Expanded;
                    let mut effects = Effects::one(PlatformCommand::RequestOverlayKeys);
                    effects.extend(self.calendar.on_notch_expanded());
                    effects
                } else {
                    Effects::none()
                }
            }
            TimerKind::HoverLeave => {
                if self.phase == NotchPhase::Expanded
                    && !self.hovered
                    && self.pending_hover_leave == Some(attempt)
                {
                    self.pending_hover_leave = None;
                    self.phase = NotchPhase::Closed;
                    Effects::none()
                } else {
                    Effects::none()
                }
            }
            TimerKind::CalendarMidnightRollover => self.calendar.on_midnight_fired(attempt),
        }
    }

    fn expand(&mut self) -> Effects<PlatformCommand> {
        let mut effects = self.cancel_hover_enter();
        effects.extend(self.cancel_hover_leave());
        self.phase = NotchPhase::Expanded;
        effects.push(PlatformCommand::RequestOverlayKeys);
        effects.extend(self.calendar.on_notch_expanded());
        effects
    }

    fn collapse(&mut self) -> Effects<PlatformCommand> {
        let mut effects = self.cancel_hover_enter();
        effects.extend(self.cancel_hover_leave());
        self.phase = NotchPhase::Closed;
        effects
    }

    fn cancel_hover_enter(&mut self) -> Effects<PlatformCommand> {
        if self.pending_hover_enter.take().is_some() {
            let _ = self.hover_enter_seq.next();
            Effects::one(PlatformCommand::CancelTimer {
                kind: TimerKind::HoverEnter,
            })
        } else {
            Effects::none()
        }
    }

    fn cancel_hover_leave(&mut self) -> Effects<PlatformCommand> {
        if self.pending_hover_leave.take().is_some() {
            let _ = self.hover_leave_seq.next();
            Effects::one(PlatformCommand::CancelTimer {
                kind: TimerKind::HoverLeave,
            })
        } else {
            Effects::none()
        }
    }
}

/// Deep coordinator pairing [`NotchMachine`] with any [`PlatformBridge`] adapter.
pub struct NotchSession<P: PlatformBridge> {
    machine: NotchMachine,
    platform: P,
}

impl<P: PlatformBridge> NotchSession<P> {
    /// Captures the initial display snapshot from `platform` and initializes the notch session.
    pub fn start(config: NotchConfig, platform: P) -> Self {
        let initial_displays = platform.displays();
        let mut session = Self {
            machine: NotchMachine::new(config),
            platform,
        };
        session.dispatch(PlatformEvent::DisplaysChanged(initial_displays));
        session
    }

    /// Initializes the notch session with a full persisted [`AppConfig`] and syncs initial
    /// platform preferences alongside the display snapshot.
    pub fn start_with_config(config: AppConfig, platform: P) -> Self {
        let initial_displays = platform.displays();
        let exclude = config.exclude_from_capture;
        let show_tray = config.show_menu_bar_icon;
        let mut session = Self {
            machine: NotchMachine::from_app_config(config, NotchGeometry::fallback()),
            platform,
        };
        session
            .platform
            .execute(PlatformCommand::SetExcludeFromCapture { excluded: exclude });
        session
            .platform
            .execute(PlatformCommand::SetMenuBarIconVisible { visible: show_tray });
        session.dispatch(PlatformEvent::DisplaysChanged(initial_displays));
        session
    }

    pub fn dispatch(&mut self, event: PlatformEvent) {
        let effects = self.machine.handle(event);
        for cmd in effects {
            self.platform.execute(cmd);
        }
    }

    pub fn machine(&self) -> &NotchMachine {
        &self.machine
    }

    pub fn machine_mut(&mut self) -> &mut NotchMachine {
        &mut self.machine
    }

    pub fn platform(&self) -> &P {
        &self.platform
    }

    pub fn platform_mut(&mut self) -> &mut P {
        &mut self.platform
    }
}
