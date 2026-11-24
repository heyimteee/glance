//! Single-draw-call concave dynamic notch shell built on Rune's native Metal backend.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_core::battery::{BatteryAlertKind, BatterySnapshot};
use glance_core::calendar::{CalendarAuthStatus, CalendarDaySnapshot};
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase, NotchTab};
use glance_core::platform::{PlatformCommand, PlatformEvent, TimerKind, TrayAction};
use glance_core::shelf::{ShelfItem, ThumbnailImage};
use rune::machine::{Attempt, Effects};
use rune::{
    Color, Cursor, Cx, El, Key, KeyEvent, Pixels, Spring, TextStyle, Transition, Tx, col, el,
    hairline, icon, row, spacer, text,
};

use crate::{battery, calendar_strip, icons, shelf};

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
    deep_dormant: Option<PendingTimer>,
    calendar_midnight: Option<PendingTimer>,
    battery_alert_dismiss: Option<PendingTimer>,
    calendar_now_epoch_secs: i64,
    /// Bounded GPU `Pixels` handles mirrored 1-to-1 with `machine.shelf().thumbnails`
    /// (`<= 16` entries, flushed 100% on `TrimEphemeralCaches` / `DeepDormant`).
    shelf_pixels: HashMap<String, Pixels>,
    command_sink: Option<CommandSink>,
}

impl NotchShellState {
    pub fn new(config: NotchConfig, geometry: NotchGeometry) -> Self {
        Self {
            machine: NotchMachine::with_geometry(config, geometry),
            hover_enter: None,
            hover_leave: None,
            deep_dormant: None,
            calendar_midnight: None,
            battery_alert_dismiss: None,
            calendar_now_epoch_secs: current_unix_epoch_secs(),
            shelf_pixels: HashMap::new(),
            command_sink: None,
        }
    }

    pub fn from_app_config(config: AppConfig, geometry: NotchGeometry) -> Self {
        Self {
            machine: NotchMachine::from_app_config(config, geometry),
            hover_enter: None,
            hover_leave: None,
            deep_dormant: None,
            calendar_midnight: None,
            battery_alert_dismiss: None,
            calendar_now_epoch_secs: current_unix_epoch_secs(),
            shelf_pixels: HashMap::new(),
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

    /// Returns the bounded GPU `Pixels` thumbnail handle for shelf item `id`, if cached.
    pub fn shelf_pixels(&self, id: &str) -> Option<&Pixels> {
        self.shelf_pixels.get(id)
    }

    /// Number of currently live GPU `Pixels` handles for File Shelf thumbnails (`<= 16`, `0` in DeepDormant).
    pub fn shelf_pixels_len(&self) -> usize {
        self.shelf_pixels.len()
    }

    /// Directly configures File Shelf items, drop-hover state, and optional thumbnails for
    /// deterministic headless `--scene` snapshots and UI tests.
    pub fn set_shelf_scene(
        &mut self,
        items: Vec<ShelfItem>,
        drop_hovered: bool,
        thumbnails: Vec<(String, ThumbnailImage)>,
    ) {
        self.shelf_pixels.clear();
        for (id, thumb) in &thumbnails {
            let px = Pixels::new();
            px.set(thumb.width, thumb.height, thumb.rgba.clone());
            self.shelf_pixels.insert(id.clone(), px);
        }
        self.machine
            .shelf_mut()
            .set_for_scene(items, drop_hovered, thumbnails);
        self.sync_shelf_pixels();
    }

    fn sync_shelf_pixels(&mut self) {
        self.shelf_pixels
            .retain(|id, _| self.machine.shelf().thumbnail(id).is_some());
    }

    fn clear_shelf_pixels(&mut self) {
        self.shelf_pixels.clear();
        self.shelf_pixels.shrink_to_fit();
    }

    /// Forces phase cleanly for deterministic headless `--scene` snapshots.
    pub fn set_scene_phase(&mut self, phase: NotchPhase) {
        self.hover_enter = None;
        self.hover_leave = None;
        self.deep_dormant = None;
        self.battery_alert_dismiss = None;
        self.machine.set_phase_for_scene(phase);
    }

    /// Forces active expanded tab for deterministic headless `--scene` snapshots.
    pub fn set_scene_tab(&mut self, tab: NotchTab) {
        self.machine.set_active_tab(tab);
    }

    /// Directly configures Battery snapshot and optional active alert for deterministic `--scene` snapshots.
    pub fn set_battery_scene(
        &mut self,
        snapshot: Option<BatterySnapshot>,
        alert: Option<BatteryAlertKind>,
    ) {
        self.battery_alert_dismiss = None;
        self.machine.battery_mut().set_for_scene(snapshot, alert);
    }

    /// Enters initial Tier 0 Dormant (or `CompactPill` if live activity is already present),
    /// scheduling the one-shot `DeepDormant` countdown via `Tx::wake_at`.
    pub fn start_dormant(&mut self, tx: &mut Tx) -> bool {
        let prev_phase = self.machine.phase();
        let effects = self.machine.start_dormant();
        self.apply_effects(effects, tx);
        self.machine.phase() != prev_phase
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

    /// Updates timings and reschedules an active `DeepDormant` countdown if needed.
    pub fn update_config(&mut self, config: NotchConfig, tx: &mut Tx) -> bool {
        let prev_phase = self.machine.phase();
        let effects = self.machine.update_config(config);
        self.apply_effects(effects, tx);
        self.machine.phase() != prev_phase
    }

    /// Dispatches one [`PlatformEvent`] through [`NotchMachine`], scheduling one-shot
    /// Rune clock wakes for timers and forwarding platform commands to the installed sink.
    pub fn dispatch(&mut self, event: PlatformEvent, tx: &mut Tx) -> bool {
        let prev_phase = self.machine.phase();
        let prev_geom = self.machine.geometry();
        let prev_tab = self.machine.active_tab();
        let prev_cal_rev = self.machine.calendar().revision();
        let prev_bat_rev = self.machine.battery().revision();
        let prev_shelf_rev = self.machine.shelf().revision();

        if let PlatformEvent::CalendarUpdated { now_epoch_secs, .. } = &event {
            self.calendar_now_epoch_secs = *now_epoch_secs;
        }

        let thumb_upload_id = match &event {
            PlatformEvent::ShelfThumbnailReady { id, .. } => Some(id.clone()),
            _ => None,
        };

        let effects = self.machine.handle(event);

        if self.machine.shelf().revision() != prev_shelf_rev {
            if let Some(id) = thumb_upload_id
                && let Some(thumb) = self.machine.shelf().thumbnail(&id)
            {
                let px = self.shelf_pixels.entry(id).or_default();
                px.set(thumb.width, thumb.height, thumb.rgba.clone());
            }
            self.sync_shelf_pixels();
        }

        self.apply_effects(effects, tx);

        self.machine.phase() != prev_phase
            || self.machine.geometry() != prev_geom
            || self.machine.active_tab() != prev_tab
            || self.machine.calendar().revision() != prev_cal_rev
            || self.machine.battery().revision() != prev_bat_rev
            || self.machine.shelf().revision() != prev_shelf_rev
    }

    fn apply_effects(&mut self, effects: Effects<PlatformCommand>, tx: &mut Tx) {
        for cmd in effects {
            match cmd {
                PlatformCommand::ScheduleTimer {
                    kind,
                    attempt,
                    delay,
                } => {
                    let due = tx.clock() + delay.as_secs_f64();
                    *self.timer_slot_mut(kind) = Some(PendingTimer { attempt, due });
                    tx.wake_at(due);
                }
                PlatformCommand::CancelTimer { kind } => {
                    *self.timer_slot_mut(kind) = None;
                }
                other @ (PlatformCommand::EnterWarmDormant | PlatformCommand::ParkGpuSurface) => {
                    tx.settle();
                    tx.blur();
                    if let Some(sink) = &self.command_sink {
                        sink(other);
                    }
                }
                PlatformCommand::TrimEphemeralCaches => {
                    // Release 100% of bounded GPU `Pixels` handles so Deep Dormant memory
                    // returns cleanly to baseline.
                    self.clear_shelf_pixels();
                    if let Some(sink) = &self.command_sink {
                        sink(PlatformCommand::TrimEphemeralCaches);
                    }
                }
                other @ (PlatformCommand::SetOverlayDisplay { .. }
                | PlatformCommand::ResizeOverlay { .. }
                | PlatformCommand::SetOverlayInput(_)
                | PlatformCommand::ShowOverlay
                | PlatformCommand::SetPassiveEdgeMonitor { .. }
                | PlatformCommand::RequestOverlayKeys
                | PlatformCommand::InitCalendar
                | PlatformCommand::RequestCalendarAccess
                | PlatformCommand::RefreshCalendar
                | PlatformCommand::SetReminderCompleted { .. }
                | PlatformCommand::ShutdownCalendar
                | PlatformCommand::SaveShelf(_)
                | PlatformCommand::PrepareShelfItem { .. }
                | PlatformCommand::RequestShelfThumbnail { .. }
                | PlatformCommand::RevealShelfItem { .. }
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
    }

    fn timer_slot_mut(&mut self, kind: TimerKind) -> &mut Option<PendingTimer> {
        match kind {
            TimerKind::HoverEnter => &mut self.hover_enter,
            TimerKind::HoverLeave => &mut self.hover_leave,
            TimerKind::DeepDormant => &mut self.deep_dormant,
            TimerKind::CalendarMidnightRollover => &mut self.calendar_midnight,
            TimerKind::BatteryAlertDismiss => &mut self.battery_alert_dismiss,
        }
    }

    /// Checks one-shot timer deadlines against `now`. Returns `false` immediately with
    /// zero allocations and zero future wakes whenever idle.
    pub fn poll_timers(&mut self, now: f64, tx: &mut Tx) -> bool {
        const EPS: f64 = 1e-6;
        let mut changed = false;

        for kind in [
            TimerKind::HoverEnter,
            TimerKind::HoverLeave,
            TimerKind::DeepDormant,
            TimerKind::CalendarMidnightRollover,
            TimerKind::BatteryAlertDismiss,
        ] {
            let slot = *self.timer_slot_mut(kind);
            if let Some(timer) = slot {
                if now + EPS >= timer.due {
                    *self.timer_slot_mut(kind) = None;
                    changed |= self.dispatch(
                        PlatformEvent::TimerFired {
                            kind,
                            attempt: timer.attempt,
                        },
                        tx,
                    );
                } else {
                    tx.wake_at(timer.due);
                }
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
/// In `WarmDormant` and `DeepDormant`, renders an empty transparent root with zero `.hit()`
/// regions so Rune disables 120 Hz pointer polling and stops CVDisplayLink immediately.
/// When visible (`CompactPill` or `ExpandedNotch`), only `"notch-silhouette"` carries `.hit()`,
/// leaving all surrounding transparent space 100% click-through under `OverlayInput::Regions`.
pub fn view(state: &NotchShellState, _cx: &mut Cx<NotchShellState>) -> El {
    if state.machine.is_dormant() {
        return col().key(KEY_NOTCH_ROOT).w_full().h_full();
    }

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
        .motion(NOTCH_SPRING);

    if expanded {
        core = core.child(expanded_body(state));
    } else if state.machine.battery().has_active_alert() {
        core = core.child(battery::compact_alert_view(state.machine.battery()));
    } else {
        core = core.child(compact_pill_body());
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
        .on_drop_hover(|s: &mut NotchShellState, entered, tx| {
            let event = if entered {
                PlatformEvent::DragEnteredNotch
            } else {
                PlatformEvent::DragLeftNotch
            };
            s.dispatch(event, tx);
        })
        .on_drop_files(|s: &mut NotchShellState, paths, tx| {
            s.dispatch(
                PlatformEvent::ShelfFilesDropped {
                    paths: paths.to_vec(),
                },
                tx,
            );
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

fn compact_pill_body() -> El {
    let left_dot = el()
        .key("compact-left-wing")
        .size(18.0, 18.0)
        .radius(5.0)
        .continuous_corners()
        .fill(Color::WHITE.alpha(0.16));

    let right_indicator = row()
        .key("compact-right-wing")
        .items_center()
        .gap(2.5)
        .child(
            el().size(2.5, 8.0)
                .radius(1.25)
                .fill(Color::WHITE.alpha(0.75)),
        )
        .child(
            el().size(2.5, 13.0)
                .radius(1.25)
                .fill(Color::WHITE.alpha(0.90)),
        )
        .child(
            el().size(2.5, 10.0)
                .radius(1.25)
                .fill(Color::WHITE.alpha(0.75)),
        )
        .child(
            el().size(2.5, 6.0)
                .radius(1.25)
                .fill(Color::WHITE.alpha(0.55)),
        );

    row()
        .key("notch-compact-inner")
        .w_full()
        .h_full()
        .px(12.0)
        .items_center()
        .child(left_dot)
        .child(spacer())
        .child(right_indicator)
}

fn expanded_body(state: &NotchShellState) -> El {
    let active_tab = state.machine.active_tab();
    let home_active = active_tab == NotchTab::Home;
    let shelf_active = active_tab == NotchTab::Shelf;

    let tab_home = el()
        .key("tab-home")
        .px(10.0)
        .py(4.0)
        .radius(8.0)
        .fill(if home_active {
            Color::WHITE.alpha(0.14)
        } else {
            Color::TRANSPARENT
        })
        .hover(Color::WHITE.alpha(if home_active { 0.16 } else { 0.08 }))
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
        })
        .child(
            text("Home")
                .font(TextStyle::new(
                    12.0,
                    if home_active { 600.0 } else { 500.0 },
                ))
                .color(Color::WHITE.alpha(if home_active { 1.0 } else { 0.55 })),
        );

    let shelf_count = state.machine.shelf().items().len();
    let mut tab_shelf = row()
        .key("tab-shelf")
        .px(10.0)
        .py(4.0)
        .radius(8.0)
        .items_center()
        .gap(5.0)
        .fill(if shelf_active {
            Color::WHITE.alpha(0.14)
        } else {
            Color::TRANSPARENT
        })
        .hover(Color::WHITE.alpha(if shelf_active { 0.16 } else { 0.08 }))
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf), tx);
        })
        .child(
            text("Shelf")
                .font(TextStyle::new(
                    12.0,
                    if shelf_active { 600.0 } else { 500.0 },
                ))
                .color(Color::WHITE.alpha(if shelf_active { 1.0 } else { 0.55 })),
        );
    if shelf_count > 0 {
        tab_shelf = tab_shelf.child(
            el().px(5.0)
                .py(1.0)
                .radius(5.0)
                .fill(Color::WHITE.alpha(if shelf_active { 0.18 } else { 0.10 }))
                .child(
                    text(shelf_count.to_string())
                        .font(TextStyle::new(9.5, 600.0))
                        .color(Color::WHITE.alpha(if shelf_active { 0.92 } else { 0.65 }))
                        .single_line(),
                ),
        );
    }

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

    let header_status = battery::header_pill_view(state.machine.battery()).unwrap_or_else(|| {
        text("Glance")
            .font(TextStyle::new(11.0, 500.0))
            .color(Color::WHITE.alpha(0.45))
    });

    let header = row()
        .key(KEY_NOTCH_HEADER)
        .w_full()
        .items_center()
        .gap(6.0)
        .child(tab_home)
        .child(tab_shelf)
        .child(spacer())
        .child(header_status)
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

    let content = match active_tab {
        NotchTab::Home => row()
            .key(KEY_NOTCH_CONTENT)
            .w_full()
            .grow(1.0)
            .gap(12.0)
            .transition(Transition::none())
            .child(card_style(
                "slot-media",
                "Now Playing",
                "No active media session",
            ))
            .child(calendar_strip::view(state)),
        NotchTab::Shelf => shelf::view(state),
    };

    col()
        .key("notch-expanded-inner")
        .w_full()
        .h_full()
        .px(18.0)
        .pt(12.0)
        .pb(16.0)
        .gap(10.0)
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
