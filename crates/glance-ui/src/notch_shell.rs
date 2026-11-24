//! Single-draw-call concave dynamic notch shell built on Rune's native Metal backend.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_core::calendar::{CalendarAuthStatus, CalendarDaySnapshot};
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent, TimerKind, TrayAction};
use rune::machine::Attempt;
use rune::{
    Color, Cx, El, Key, KeyEvent, Spring, TextStyle, Transition, Tx, col, el, hairline, icon, row,
    spacer, text,
};

use crate::{calendar_strip, icons};

/// 120 Hz analytic spring governing concave notch expansion and collapse.
pub const NOTCH_SPRING: Spring = Spring::SNAPPY;

pub const KEY_NOTCH_ROOT: &str = "notch-root";
pub const KEY_NOTCH_SILHOUETTE: &str = "notch-silhouette";
pub const KEY_NOTCH_SHOULDER_LEFT: &str = "notch-shoulder-left";
pub const KEY_NOTCH_CORE: &str = "notch-core";
pub const KEY_NOTCH_SHOULDER_RIGHT: &str = "notch-shoulder-right";
pub const KEY_NOTCH_HEADER: &str = "notch-header";
pub const KEY_NOTCH_CONTENT: &str = "notch-content";

type CommandSink = Arc<dyn Fn(PlatformCommand) + Send + Sync>;

#[derive(Clone, Copy, Debug)]
struct PendingTimer {
    attempt: Attempt,
    due: f64,
}

fn current_unix_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// UI-layer adapter binding [`NotchMachine`] to Rune's event loop (`Tx::wake_at` + `poll`)
/// and forwarding overlay commands across the `PlatformBridge` seam.
pub struct NotchShellState {
    machine: NotchMachine,
    hover_enter: Option<PendingTimer>,
    hover_leave: Option<PendingTimer>,
    calendar_midnight: Option<PendingTimer>,
    calendar_now_epoch_secs: i64,
    command_sink: Option<CommandSink>,
}

impl NotchShellState {
    pub fn new(config: NotchConfig, geometry: NotchGeometry) -> Self {
        Self {
            machine: NotchMachine::with_geometry(config, geometry),
            hover_enter: None,
            hover_leave: None,
            calendar_midnight: None,
            calendar_now_epoch_secs: current_unix_epoch_secs(),
            command_sink: None,
        }
    }

    pub fn from_app_config(config: AppConfig, geometry: NotchGeometry) -> Self {
        Self {
            machine: NotchMachine::from_app_config(config, geometry),
            hover_enter: None,
            hover_leave: None,
            calendar_midnight: None,
            calendar_now_epoch_secs: current_unix_epoch_secs(),
            command_sink: None,
        }
    }

    pub fn with_command_sink(mut self, sink: CommandSink) -> Self {
        self.command_sink = Some(sink);
        self
    }

    pub fn set_command_sink(&mut self, sink: CommandSink) {
        self.command_sink = Some(sink);
    }

    pub const fn machine(&self) -> &NotchMachine {
        &self.machine
    }

    pub fn machine_mut(&mut self) -> &mut NotchMachine {
        &mut self.machine
    }

    pub const fn calendar_now_epoch_secs(&self) -> i64 {
        self.calendar_now_epoch_secs
    }

    /// Forces phase cleanly for deterministic headless `--scene` snapshots.
    pub fn set_scene_phase(&mut self, phase: NotchPhase) {
        self.hover_enter = None;
        self.hover_leave = None;
        self.machine.set_phase_for_scene(phase);
    }

    /// Directly configures Calendar state and timestamp for deterministic headless scenes & tests.
    pub fn set_calendar_scene(
        &mut self,
        auth_status: CalendarAuthStatus,
        snapshot: Option<CalendarDaySnapshot>,
        now_epoch_secs: i64,
    ) {
        self.calendar_midnight = None;
        self.calendar_now_epoch_secs = now_epoch_secs;
        self.machine
            .calendar_mut()
            .set_for_scene(auth_status, snapshot);
    }

    /// Updates connected displays through the core state machine.
    pub fn set_displays(&mut self, displays: Vec<DisplayGeometry>, tx: &mut Tx) -> bool {
        self.dispatch(PlatformEvent::DisplaysChanged(displays), tx)
    }

    /// Dispatches one [`PlatformEvent`] through [`NotchMachine`], scheduling one-shot
    /// Rune clock wakes for timers and forwarding platform commands to the installed sink.
    pub fn dispatch(&mut self, event: PlatformEvent, tx: &mut Tx) -> bool {
        let prev_phase = self.machine.phase();
        let prev_geom = self.machine.geometry();
        let prev_cal_rev = self.machine.calendar().revision();

        if let PlatformEvent::CalendarUpdated { now_epoch_secs, .. } = &event {
            self.calendar_now_epoch_secs = *now_epoch_secs;
        }

        let effects = self.machine.handle(event);
        for cmd in effects {
            match cmd {
                PlatformCommand::ScheduleTimer {
                    kind,
                    attempt,
                    delay,
                } => {
                    let due = tx.clock() + delay.as_secs_f64();
                    let slot = match kind {
                        TimerKind::HoverEnter => &mut self.hover_enter,
                        TimerKind::HoverLeave => &mut self.hover_leave,
                        TimerKind::CalendarMidnightRollover => &mut self.calendar_midnight,
                    };
                    *slot = Some(PendingTimer { attempt, due });
                    tx.wake_at(due);
                }
                PlatformCommand::CancelTimer { kind } => {
                    let slot = match kind {
                        TimerKind::HoverEnter => &mut self.hover_enter,
                        TimerKind::HoverLeave => &mut self.hover_leave,
                        TimerKind::CalendarMidnightRollover => &mut self.calendar_midnight,
                    };
                    *slot = None;
                }
                other @ (PlatformCommand::SetOverlayDisplay { .. }
                | PlatformCommand::ResizeOverlay { .. }
                | PlatformCommand::RequestOverlayKeys
                | PlatformCommand::InitCalendar
                | PlatformCommand::RequestCalendarAccess
                | PlatformCommand::RefreshCalendar
                | PlatformCommand::SetReminderCompleted { .. }
                | PlatformCommand::ShutdownCalendar
                | PlatformCommand::SetExcludeFromCapture { .. }
                | PlatformCommand::SetMenuBarIconVisible { .. }
                | PlatformCommand::SaveConfig(_)
                | PlatformCommand::OpenSettings { .. }
                | PlatformCommand::QuitApp) => {
                    if let Some(sink) = &self.command_sink {
                        sink(other);
                    }
                }
            }
        }

        self.machine.phase() != prev_phase
            || self.machine.geometry() != prev_geom
            || self.machine.calendar().revision() != prev_cal_rev
    }

    /// Checks one-shot timer deadlines against `now`. Returns `false` immediately with
    /// zero allocations and zero future wakes whenever idle.
    pub fn poll_timers(&mut self, now: f64, tx: &mut Tx) -> bool {
        const EPS: f64 = 1e-6;
        let mut changed = false;

        if let Some(timer) = self.hover_enter {
            if now + EPS >= timer.due {
                self.hover_enter = None;
                changed |= self.dispatch(
                    PlatformEvent::TimerFired {
                        kind: TimerKind::HoverEnter,
                        attempt: timer.attempt,
                    },
                    tx,
                );
            } else {
                tx.wake_at(timer.due);
            }
        }

        if let Some(timer) = self.hover_leave {
            if now + EPS >= timer.due {
                self.hover_leave = None;
                changed |= self.dispatch(
                    PlatformEvent::TimerFired {
                        kind: TimerKind::HoverLeave,
                        attempt: timer.attempt,
                    },
                    tx,
                );
            } else {
                tx.wake_at(timer.due);
            }
        }

        if let Some(timer) = self.calendar_midnight {
            if now + EPS >= timer.due {
                self.calendar_midnight = None;
                changed |= self.dispatch(
                    PlatformEvent::TimerFired {
                        kind: TimerKind::CalendarMidnightRollover,
                        attempt: timer.attempt,
                    },
                    tx,
                );
            } else {
                tx.wake_at(timer.due);
            }
        }

        changed
    }

    pub fn handle_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if event.key == Key::Escape && self.machine.is_expanded() {
            return self.dispatch(PlatformEvent::EscapePressed, tx);
        }
        let plain_cmd = !event.mods.shift && !event.mods.alt && !event.mods.ctrl;
        if plain_cmd && event.is_command(',') {
            let _ = self.dispatch(PlatformEvent::TrayAction(TrayAction::OpenSettings), tx);
            return true;
        }
        if plain_cmd && event.is_command('q') {
            let _ = self.dispatch(PlatformEvent::TrayAction(TrayAction::Quit), tx);
            return true;
        }
        false
    }
}

/// Rune `poll` entrypoint wired to [`NotchShellState::poll_timers`].
pub fn poll(state: &mut NotchShellState, now: f64, tx: &mut Tx) -> bool {
    state.poll_timers(now, tx)
}

/// Rune `on_key` entrypoint wired to [`NotchShellState::handle_key`].
pub fn on_key(state: &mut NotchShellState, event: &KeyEvent, tx: &mut Tx) -> bool {
    state.handle_key(event, tx)
}

/// Pure declarative view rendering the single-draw-call concave notch silhouette.
///
/// Only `"notch-silhouette"` carries `.hit()`, so under `OverlayInput::Regions` every
/// transparent pixel surrounding the notch passes clicks straight through to the macOS
/// menu bar and underlying applications.
pub fn view(state: &NotchShellState, _cx: &mut Cx<NotchShellState>) -> El {
    let dims = state.machine.dimensions();
    let expanded = state.machine.is_expanded();
    let top_r = dims.top_corner_radius;
    let bottom_r = dims.bottom_corner_radius;

    let left_shoulder = icon(&icons::NOTCH_SHOULDER_LEFT, top_r)
        .key(KEY_NOTCH_SHOULDER_LEFT)
        .color(Color::BLACK)
        .motion(NOTCH_SPRING);

    let right_shoulder = icon(&icons::NOTCH_SHOULDER_RIGHT, top_r)
        .key(KEY_NOTCH_SHOULDER_RIGHT)
        .color(Color::BLACK)
        .motion(NOTCH_SPRING);

    let mut core = col()
        .key(KEY_NOTCH_CORE)
        .w(dims.core_width)
        .h(dims.height)
        .fill(Color::BLACK)
        .corners([0.0, 0.0, bottom_r, bottom_r])
        .continuous_corners()
        .clip_corners([0.0, 0.0, bottom_r, bottom_r])
        .motion(NOTCH_SPRING);

    if expanded {
        core = core.child(expanded_body(state));
    }

    let silhouette = row()
        .key(KEY_NOTCH_SILHOUETTE)
        .items_start()
        .hit()
        .motion(NOTCH_SPRING)
        .on_hover_change(|s: &mut NotchShellState, entered, tx| {
            let event = if entered {
                PlatformEvent::PointerEnteredNotch
            } else {
                PlatformEvent::PointerLeftNotch
            };
            s.dispatch(event, tx);
        })
        .on_press_tx(|s: &mut NotchShellState, tx| {
            if !s.machine().is_expanded() {
                s.dispatch(PlatformEvent::NotchClicked, tx);
            }
        })
        .child(left_shoulder)
        .child(core)
        .child(right_shoulder);

    col()
        .key(KEY_NOTCH_ROOT)
        .w_full()
        .h_full()
        .items_center()
        .justify_start()
        .child(silhouette)
}

fn expanded_body(state: &NotchShellState) -> El {
    let tab_active = el()
        .key("tab-home")
        .px(10.0)
        .py(4.0)
        .radius(8.0)
        .fill(Color::WHITE.alpha(0.14))
        .child(
            text("Home")
                .font(TextStyle::new(12.0, 600.0))
                .color(Color::WHITE),
        );

    let tab_shelf = el().key("tab-shelf").px(10.0).py(4.0).radius(8.0).child(
        text("Shelf")
            .font(TextStyle::new(12.0, 500.0))
            .color(Color::WHITE.alpha(0.55)),
    );

    let esc_badge = el()
        .key("notch-esc-hint")
        .px(7.0)
        .py(3.0)
        .radius(6.0)
        .fill(Color::WHITE.alpha(0.08))
        .border(1.0, Color::WHITE.alpha(0.10))
        .child(
            text("ESC")
                .font(TextStyle::new(10.0, 600.0))
                .color(Color::WHITE.alpha(0.60)),
        );

    let header = row()
        .key(KEY_NOTCH_HEADER)
        .w_full()
        .items_center()
        .gap(6.0)
        .child(tab_active)
        .child(tab_shelf)
        .child(spacer())
        .child(
            text("Glance")
                .font(TextStyle::new(11.0, 500.0))
                .color(Color::WHITE.alpha(0.45)),
        )
        .child(esc_badge);

    let card_style = |key: &'static str, title: &'static str, subtitle: &'static str| {
        col()
            .key(key)
            .grow(1.0)
            .h_full()
            .p_card()
            .radius(14.0)
            .continuous_corners()
            .fill(Color::WHITE.alpha(0.045))
            .border(1.0, Color::WHITE.alpha(0.07))
            .justify_center()
            .gap(4.0)
            .child(
                text(title)
                    .font(TextStyle::new(13.0, 600.0))
                    .color(Color::WHITE.alpha(0.90)),
            )
            .child(
                text(subtitle)
                    .font(TextStyle::new(11.0, 400.0))
                    .color(Color::WHITE.alpha(0.48)),
            )
    };

    let content = row()
        .key(KEY_NOTCH_CONTENT)
        .w_full()
        .grow(1.0)
        .gap(12.0)
        .child(card_style(
            "slot-media",
            "Now Playing",
            "No active media session",
        ))
        .child(calendar_strip::view(state));

    col()
        .key("notch-expanded-inner")
        .w_full()
        .h_full()
        .px(18.0)
        .pt(12.0)
        .pb(16.0)
        .gap(10.0)
        .transition(Transition::opacity())
        .child(header)
        .child(hairline(Color::WHITE.alpha(0.08)))
        .child(content)
}

trait CardPadding {
    fn p_card(self) -> Self;
}

impl CardPadding for El {
    fn p_card(self) -> Self {
        self.px(14.0).py(12.0)
    }
}
