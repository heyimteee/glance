//! Lazy secondary Settings & on-demand `procwatch` Memory Dashboard window (`720×500 pt`).
//!
//! Monochrome Studio: neutral system-aware surfaces, one 1 px hairline, one glacier accent and
//! semantic sage/sand/clay status. Light and dark follow `Cx::system_dark()`.
//!
//! GPU & memory invariants:
//! - Instantiated lazily on every open via `rune::open_window` without `.keep_running()` and
//!   with `.release_gpu_when_closed()` so startup GPU cost is strictly `0 MB`, closing Settings
//!   finishes the Rune Host and releases its Runtime, `NSWindow`, `CAMetalLayer`, `IOSurface`
//!   and Metal device, and the next open recreates them from the same app spec.
//! - Zero offscreen `Rgba16Float` layers: strictly avoids blur passes, `.clip_rounded()`,
//!   `.clip_corners()`, box shadows, gradients and `Transition::opacity()`, rendering every
//!   surface, hairline, toggle thumb, focus ring and proportional bar inside Rune's single
//!   instanced Metal uber pass.
//! - Zero background timers: the Memory & Performance sample runs on open, on Refresh, and on
//!   the Trim & Park follow-up only. No periodic `Tx::wake_at` keeps the window repainting.
//! - One settle per open: the open/show path arms exactly one one-shot settle sample; a duplicate
//!   host visibility notification for the same open neither samples nor re-arms it.
//! - The current footprint is never the first-paint compositor peak: an open/show shows a
//!   neutral `Measuring…` placeholder until the single one-shot settle sample lands, while the
//!   immediate sample still feeds the lifetime peak, subsystem gauges and sample sequence.

use std::sync::Arc;

use glance_core::calendar::CalendarAuthStatus;
use glance_core::config::{AppConfig, FullscreenAutoHide};
use glance_core::display::DisplayGeometry;
use glance_core::machine::NotchPhase;
use glance_core::motion::{MotionSpec, MotionSpeedTier};
use glance_core::platform::SettingsTab;
use glance_core::settings::{
    DEEP_DORMANT_PRESETS_SECS, HOVER_DELAY_MS_MAX, HOVER_DELAY_MS_MIN, HOVER_DELAY_STEP_MS,
    SettingsAction, SettingsModel,
};
use glance_core::telemetry::{
    BudgetHealth, CURRENT_FOOTPRINT_LABEL, LIFETIME_PEAK_LABEL, MemoryTelemetry, V1MemoryCeilings,
    format_compact_bytes, format_mb, phase_label,
};
use rune::{
    Align, Color, Cursor, Cx, Drag, El, Icon, Key, KeyEvent, Phase, SpringPair, Transition, Tx,
    col, el, hairline, row, spacer, text,
};

use crate::{icons, theme};

/// Fixed Preferences window dimensions in logical points.
pub const SETTINGS_WINDOW_SIZE: (f32, f32) = (720.0, 500.0);

/// Rapid follow-up sample delay after clicking "Trim & Park Now".
pub const FORCE_DORMANT_FOLLOWUP_SECS: f64 = 0.30;

/// One-shot delay after the Memory tab becomes visible, so the readout settles past the
/// Settings window's first-paint compositor peak. Never rescheduled into a periodic loop.
pub const SETTLE_SAMPLE_SECS: f64 = 2.5;

/// Neutral placeholder shown as `CURRENT FOOTPRINT` until the one-shot settle sample lands.
/// The immediate sample still feeds the lifetime peak, subsystem gauges and sample sequence,
/// but its compositor-inflated value is never presented as the current footprint.
pub const MEASURING_FOOTPRINT_LABEL: &str = "Measuring…";

const PRIVACY_CALENDARS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";

pub const KEY_SETTINGS_ROOT: &str = "settings-root";
pub const KEY_SETTINGS_DRAG_HEADER: &str = "settings-drag-header";
pub const KEY_SETTINGS_SIDEBAR: &str = "settings-sidebar";
pub const KEY_SETTINGS_CONTENT: &str = "settings-content";

pub const KEY_SETTINGS_NAV_GENERAL: &str = "settings-nav-general";
pub const KEY_SETTINGS_NAV_MEDIA: &str = "settings-nav-media";
pub const KEY_SETTINGS_NAV_MEMORY: &str = "settings-nav-memory";

pub const KEY_SETTINGS_DISPLAY_AUTO: &str = "settings-display-auto";
pub const KEY_SETTINGS_TOGGLE_AUTO_SWITCH: &str = "settings-toggle-auto-switch";
pub const KEY_SETTINGS_FS_NEVER: &str = "settings-fs-never";
pub const KEY_SETTINGS_FS_NOW_PLAYING: &str = "settings-fs-now-playing";
pub const KEY_SETTINGS_FS_ANY_APP: &str = "settings-fs-any-app";
pub const KEY_SETTINGS_HOVER_SLIDER: &str = "settings-slider-hover-delay";
pub const KEY_SETTINGS_HOVER_DEC: &str = "settings-hover-dec";
pub const KEY_SETTINGS_HOVER_INC: &str = "settings-hover-inc";
pub const KEY_SETTINGS_MOTION_CALM: &str = "settings-motion-calm";
pub const KEY_SETTINGS_MOTION_BALANCED: &str = "settings-motion-balanced";
pub const KEY_SETTINGS_MOTION_SNAPPY: &str = "settings-motion-snappy";
pub const KEY_SETTINGS_MOTION_SPEED_VALUE: &str = "settings-motion-speed-value";
pub const KEY_SETTINGS_MOTION_REDUCE_NOTE: &str = "settings-motion-reduce-note";
pub const KEY_SETTINGS_MOTION_PREVIEW: &str = "settings-motion-preview";
pub const KEY_SETTINGS_MOTION_PREVIEW_KNOB: &str = "settings-motion-preview-knob";
pub const KEY_SETTINGS_DORMANT_15: &str = "settings-dormant-15";
pub const KEY_SETTINGS_DORMANT_30: &str = "settings-dormant-30";
pub const KEY_SETTINGS_DORMANT_60: &str = "settings-dormant-60";
pub const KEY_SETTINGS_DORMANT_120: &str = "settings-dormant-120";
pub const KEY_SETTINGS_DORMANT_300: &str = "settings-dormant-300";
pub const KEY_SETTINGS_TOGGLE_CAPTURE: &str = "settings-toggle-capture";
pub const KEY_SETTINGS_TOGGLE_MENUBAR: &str = "settings-toggle-menubar";

pub const KEY_SETTINGS_TOGGLE_MEDIAREMOTE: &str = "settings-toggle-mediaremote";
pub const KEY_SETTINGS_MEDIA_HELPER_STATUS: &str = "settings-media-helper-status";
pub const KEY_SETTINGS_TOGGLE_CALENDAR: &str = "settings-toggle-calendar";
pub const KEY_SETTINGS_CALENDAR_AUTH_BADGE: &str = "settings-calendar-auth-badge";
pub const KEY_SETTINGS_CALENDAR_REQUEST_BTN: &str = "settings-calendar-request-btn";
pub const KEY_SETTINGS_CALENDAR_PRIVACY_BTN: &str = "settings-calendar-privacy-btn";

pub const KEY_SETTINGS_MEMORY_FOOTPRINT: &str = "settings-memory-footprint";
pub const KEY_SETTINGS_MEMORY_PHASE_BADGE: &str = "settings-memory-phase-badge";
pub const KEY_SETTINGS_STAT_PEAK: &str = "settings-stat-peak";
pub const KEY_SETTINGS_STAT_RESIDENT: &str = "settings-stat-resident";
pub const KEY_SETTINGS_STAT_CPU: &str = "settings-stat-cpu";
pub const KEY_SETTINGS_STAT_FDS: &str = "settings-stat-fds";
pub const KEY_SETTINGS_BTN_REFRESH: &str = "settings-btn-refresh";
pub const KEY_SETTINGS_BTN_FORCE_DEEP_DORMANT: &str = "settings-btn-force-deep-dormant";
pub const KEY_SETTINGS_CLOSE_BTN: &str = "settings-btn-close";

const SIDEBAR_WIDTH: f32 = 188.0;
const CONTENT_PAD: f32 = 24.0;
const HOVER_SLIDER_WIDTH: f32 = 148.0;
const COCKPIT_BAR_WIDTH: f32 = 430.0;
const SUBSYSTEM_BAR_WIDTH: f32 = 180.0;

/// Displayed application version. The workspace release bump lands with the release ticket;
/// Settings must never show a stale major version.
pub const APP_VERSION_LABEL: &str = "1.2.0";

type ActionSink = Arc<dyn Fn(SettingsAction) + Send + Sync>;
type TelemetrySampler = Arc<dyn Fn(NotchPhase, u64) -> MemoryTelemetry + Send + Sync>;
type CloseHandler = Arc<dyn Fn() + Send + Sync>;

fn health_color(palette: &theme::Palette, health: BudgetHealth) -> Color {
    match health {
        BudgetHealth::Healthy => palette.status_sage,
        BudgetHealth::NearLimit => palette.status_sand,
        BudgetHealth::OverBudget => palette.status_clay,
    }
}

fn phase_dot_color(palette: &theme::Palette, phase: NotchPhase) -> Color {
    match phase {
        NotchPhase::DeepDormant => palette.status_sage,
        NotchPhase::WarmDormant => palette.ink_tertiary,
        NotchPhase::CompactPill | NotchPhase::ExpandedNotch => palette.accent,
    }
}

/// UI-layer state for Glance's lazy secondary Settings window.
pub struct SettingsWindowState {
    model: SettingsModel,
    action_sink: Option<ActionSink>,
    telemetry_sampler: Option<TelemetrySampler>,
    close_handler: Option<CloseHandler>,
    sample_seq: u64,
    /// One one-shot sample after the window has settled (see [`SETTLE_SAMPLE_SECS`]).
    settle_sample_due: Option<f64>,
    /// One rapid follow-up sample after "Trim & Park Now"; never rescheduled.
    rapid_sample_due: Option<f64>,
    /// `true` after an open/show until the one-shot settle sample lands: the current footprint
    /// renders as [`MEASURING_FOOTPRINT_LABEL`] instead of the first-paint compositor peak.
    measuring_footprint: bool,
    /// First unaccounted-bytes sample after the current open, so the live readout can show a
    /// true leak delta instead of the absolute OS/Metal floor.
    unaccounted_baseline: Option<i64>,
    /// Local state for the "Preview Motion" track; never persisted and timer-free.
    motion_preview_on: bool,
}

impl Default for SettingsWindowState {
    fn default() -> Self {
        Self::new(AppConfig::default())
    }
}

impl SettingsWindowState {
    pub fn new(config: AppConfig) -> Self {
        Self {
            model: SettingsModel::new(config),
            action_sink: None,
            telemetry_sampler: None,
            close_handler: None,
            sample_seq: 0,
            settle_sample_due: None,
            rapid_sample_due: None,
            measuring_footprint: false,
            unaccounted_baseline: None,
            motion_preview_on: false,
        }
    }

    pub fn with_action_sink(mut self, sink: ActionSink) -> Self {
        self.action_sink = Some(sink);
        self
    }

    pub fn set_action_sink(&mut self, sink: ActionSink) {
        self.action_sink = Some(sink);
    }

    pub fn with_telemetry_sampler(mut self, sampler: TelemetrySampler) -> Self {
        self.telemetry_sampler = Some(sampler);
        self
    }

    pub fn set_telemetry_sampler(&mut self, sampler: TelemetrySampler) {
        self.telemetry_sampler = Some(sampler);
    }

    pub fn set_close_handler(&mut self, handler: CloseHandler) {
        self.close_handler = Some(handler);
    }

    pub const fn model(&self) -> &SettingsModel {
        &self.model
    }

    /// The shared motion language for this animation-speed preference.
    pub fn motion_spec(&self, reduced_motion: bool) -> MotionSpec {
        self.model.motion_spec(reduced_motion)
    }

    /// Flips the local preview track without touching configuration or scheduling a timer.
    pub fn toggle_motion_preview(&mut self) {
        self.motion_preview_on = !self.motion_preview_on;
    }

    pub fn model_mut(&mut self) -> &mut SettingsModel {
        &mut self.model
    }

    pub const fn has_pending_telemetry_timer(&self) -> bool {
        self.settle_sample_due.is_some() || self.rapid_sample_due.is_some()
    }

    /// True while the Memory tab is waiting for its one-shot settle sample after an open/show.
    pub const fn is_measuring(&self) -> bool {
        self.measuring_footprint
    }

    /// The value the Memory tab currently shows as `CURRENT FOOTPRINT`. `None` while measuring,
    /// so neither the UI nor the release gate can ever publish the first-paint peak.
    pub fn displayed_current_mb(&self) -> Option<f64> {
        if self.measuring_footprint {
            None
        } else {
            Some(self.model.telemetry().footprint_mb())
        }
    }

    /// Budget shown by the Memory tab: the 55 MB Settings-open ceiling, not the notch-phase
    /// ceiling. The visible Settings window is part of the measured footprint, so comparing
    /// ~43 MB against Deep Dormant's 18 MB would falsely flag it over budget. The notch phase
    /// stays visible as a separate label.
    pub const fn memory_budget_ceiling_mb(&self) -> f64 {
        V1MemoryCeilings::SETTINGS_OPEN_MB
    }

    /// Fraction of the Settings-open budget consumed by the current footprint.
    pub fn memory_budget_ratio(&self) -> f64 {
        self.model
            .telemetry()
            .ceiling_ratio_for(self.memory_budget_ceiling_mb())
    }

    /// Health of the Memory tab readout against the Settings-open budget.
    pub fn memory_budget_health(&self) -> BudgetHealth {
        self.model
            .telemetry()
            .budget_health_for_ceiling(self.memory_budget_ceiling_mb())
    }

    /// Configures deterministic scene state for headless `--window settings --scene ...` snaps.
    pub fn set_for_scene(
        &mut self,
        tab: SettingsTab,
        config: AppConfig,
        displays: Vec<DisplayGeometry>,
        calendar_auth: CalendarAuthStatus,
        phase: NotchPhase,
        telemetry: MemoryTelemetry,
    ) {
        self.cancel_telemetry_timers();
        self.measuring_footprint = false;
        self.model.set_visible(false);
        self.model.select_tab(tab);
        self.model
            .sync_from_notch(config, displays, calendar_auth, phase);
        self.model.update_telemetry(telemetry);
    }

    /// Opens Settings visibly onto `tab`: one immediate sample plus one one-shot settle sample
    /// when the Memory tab is showing. The immediate value stays hidden from the current
    /// footprint until the settle sample lands, so the first-paint compositor peak is never
    /// rendered as `CURRENT FOOTPRINT`.
    pub fn open_on_tab(&mut self, tab: SettingsTab, tx: &mut Tx) {
        self.model.set_visible(true);
        self.model.select_tab(tab);
        self.unaccounted_baseline = None;
        self.sample_if_visible(tx, true);
    }

    /// Switches tabs interactively from the sidebar. Entering the Memory tab samples
    /// immediately and shows that value; the window has already painted, so no compositor
    /// first-paint peak is involved.
    pub fn select_tab(&mut self, tab: SettingsTab, tx: &mut Tx) {
        if self.model.select_tab(tab) {
            self.sample_if_visible(tx, false);
        }
    }

    /// Handles window visibility transitions (`App::on_visibility`).
    ///
    /// Only a real transition acts. A warm open sets the model visible before the native window
    /// is shown, so the host's subsequent "visible" notification is the same open: sampling or
    /// re-arming there would take a second immediate sample, push the settle sample past the
    /// readout instant, and re-enter `Measuring…` if it lands after the settle already fired.
    pub fn handle_visibility(&mut self, visible: bool, tx: &mut Tx) {
        if self.model.is_visible() == visible {
            return;
        }
        if visible {
            self.unaccounted_baseline = None;
        }
        self.model.set_visible(visible);
        if visible {
            // A hidden window is destroyed and recreated on show, so its first paint has the
            // same compositor peak: measure again before publishing a current footprint.
            self.sample_if_visible(tx, true);
        } else {
            self.cancel_telemetry_timers();
            self.measuring_footprint = false;
            tx.settle();
        }
    }

    /// Handles window close (`App::on_close`), immediately cancelling all live telemetry timers.
    pub fn handle_close(&mut self, tx: &mut Tx) {
        self.model.set_visible(false);
        self.cancel_telemetry_timers();
        self.measuring_footprint = false;
        self.unaccounted_baseline = None;
        tx.settle();
    }

    fn emit(&self, action: Option<SettingsAction>) {
        if let Some(act) = action
            && let Some(sink) = &self.action_sink
        {
            sink(act);
        }
    }

    fn sample_now(&mut self) -> bool {
        let Some(sampler) = &self.telemetry_sampler else {
            return false;
        };
        self.sample_seq = self.sample_seq.wrapping_add(1);
        let sample = sampler(self.model.notch_phase(), self.sample_seq);
        if self.unaccounted_baseline.is_none() {
            self.unaccounted_baseline = sample.unaccounted_bytes;
        }
        self.model.update_telemetry(sample)
    }

    /// Unaccounted bytes grown since this Settings open (`0` until the first sample).
    pub fn unaccounted_delta_bytes(&self) -> i64 {
        let current = self.model.telemetry().unaccounted_bytes.unwrap_or(0);
        current - self.unaccounted_baseline.unwrap_or(current)
    }

    fn cancel_telemetry_timers(&mut self) {
        self.settle_sample_due = None;
        self.rapid_sample_due = None;
    }

    /// Samples once when the Memory tab becomes visible and schedules exactly one settle sample.
    /// Every hide, close or tab change cancels it; a fired sample schedules nothing further.
    /// `hold_current_display` is set on an open/show so the immediate sample only feeds the
    /// lifetime peak and gauges until the settle sample replaces the measuring placeholder.
    fn sample_if_visible(&mut self, tx: &mut Tx, hold_current_display: bool) {
        self.cancel_telemetry_timers();
        if self.model.should_poll_telemetry() {
            self.measuring_footprint = hold_current_display;
            let _ = self.sample_now();
            let settle_due = tx.clock() + SETTLE_SAMPLE_SECS;
            self.settle_sample_due = Some(settle_due);
            tx.wake_at(settle_due);
        } else {
            self.measuring_footprint = false;
        }
    }

    /// Samples the live telemetry on demand (Refresh) and shows the value immediately; no
    /// background timer follows. Any pending settle sample still fires once.
    pub fn refresh_telemetry(&mut self, _tx: &mut Tx) {
        if self.model.should_poll_telemetry() {
            let _ = self.sample_now();
            self.measuring_footprint = false;
        }
    }

    /// Triggers Force Deep Dormant + trims caches, shows an immediate sample, and schedules a
    /// rapid +300 ms follow-up sample so the live cockpit visibly reflects the drop right after
    /// parking Metal.
    pub fn trigger_force_deep_dormant(&mut self, tx: &mut Tx) {
        let action = self.model.force_deep_dormant();
        self.emit(Some(action));
        if self.model.should_poll_telemetry() {
            let _ = self.sample_now();
            self.measuring_footprint = false;
            let rapid_due = tx.clock() + FORCE_DORMANT_FOLLOWUP_SECS;
            self.rapid_sample_due = Some(rapid_due);
            tx.wake_at(rapid_due);
        }
    }

    /// Rune `poll` hook for the one-shot settle and Trim & Park follow-up samples. Neither
    /// reschedules itself, so no periodic telemetry timer can exist.
    pub fn poll_telemetry(&mut self, now: f64, tx: &mut Tx) -> bool {
        const EPS: f64 = 1e-6;
        if !self.model.should_poll_telemetry() {
            self.cancel_telemetry_timers();
            self.measuring_footprint = false;
            return false;
        }
        let settle_ready = self.settle_sample_due.is_some_and(|due| now + EPS >= due);
        let rapid_ready = self.rapid_sample_due.is_some_and(|due| now + EPS >= due);
        if settle_ready {
            self.settle_sample_due = None;
        }
        if rapid_ready {
            self.rapid_sample_due = None;
        }
        if settle_ready || rapid_ready {
            self.measuring_footprint = false;
            return self.sample_now();
        }
        match (self.settle_sample_due, self.rapid_sample_due) {
            (Some(settle), Some(rapid)) => tx.wake_at(settle.min(rapid)),
            (Some(due), None) | (None, Some(due)) => tx.wake_at(due),
            (None, None) => {}
        }
        false
    }

    /// Requests closing Settings: the app's close handler closes the window, which finishes the
    /// Rune Host/Runtime and releases the `IOSurface`/GPU; the next open recreates them lazily.
    pub fn request_close(&mut self, tx: &mut Tx) {
        self.handle_close(tx);
        if let Some(handler) = &self.close_handler {
            handler();
        } else {
            tx.close_window();
        }
    }

    pub fn handle_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let plain_cmd = !event.mods.shift && !event.mods.alt && !event.mods.ctrl;
        if event.key == Key::Escape || (plain_cmd && event.is_command('w')) {
            self.request_close(tx);
            return true;
        }
        false
    }

    fn handle_hover_slider_drag(&mut self, drag: &Drag) {
        let track_w = if drag.w > 1.0 {
            drag.w
        } else {
            HOVER_SLIDER_WIDTH
        };
        let frac = (drag.x / track_w).clamp(0.0, 1.0);
        let raw_ms = frac * HOVER_DELAY_MS_MAX as f32;
        let step = HOVER_DELAY_STEP_MS as f32;
        let snapped = ((raw_ms / step).round() * step)
            .clamp(HOVER_DELAY_MS_MIN as f32, HOVER_DELAY_MS_MAX as f32)
            as u64;
        if matches!(drag.phase, Phase::Down | Phase::Move | Phase::Up) && !drag.cancelled() {
            let act = self.model.set_hover_delay_ms(snapped);
            self.emit(act);
        }
    }
}

/// Rune `poll` entrypoint wired to [`SettingsWindowState::poll_telemetry`].
pub fn poll(state: &mut SettingsWindowState, now: f64, tx: &mut Tx) -> bool {
    state.poll_telemetry(now, tx)
}

/// Rune `on_key` entrypoint wired to [`SettingsWindowState::handle_key`].
pub fn on_key(state: &mut SettingsWindowState, event: &KeyEvent, tx: &mut Tx) -> bool {
    state.handle_key(event, tx)
}

/// Rune `on_close` entrypoint ensuring zero lingering timers when Settings closes.
pub fn on_close(state: &mut SettingsWindowState, tx: &mut Tx) {
    state.handle_close(tx);
}

/// Rune `on_visibility` entrypoint synchronizing live telemetry timer gating.
pub fn on_visibility(state: &mut SettingsWindowState, visible: bool, tx: &mut Tx) {
    state.handle_visibility(visible, tx);
}
/// Declarative Preferences window view (`720×500 pt`).
pub fn view(state: &SettingsWindowState, cx: &mut Cx<SettingsWindowState>) -> El {
    let palette = theme::Palette::for_appearance(cx.system_dark());
    cx.focus_ring(1.5, 1.0, palette.focus);

    let active_tab = state.model.active_tab();
    let (title, subtitle) = tab_header(active_tab);
    let motion = state.motion_spec(cx.is_reduced_motion());

    let body = match active_tab {
        SettingsTab::General => general_tab(state, &palette, motion),
        SettingsTab::MediaAndCalendar => media_and_calendar_tab(state, &palette, motion),
        SettingsTab::MemoryAndPerformance => memory_and_performance_tab(state, &palette),
    }
    .transition(settings_tab_transition(motion));

    // A single full-width drag header makes moving the borderless window discoverable. Its
    // only interactive control (close) is marked `.no_window_drag()` so it still presses.
    col()
        .key(KEY_SETTINGS_ROOT)
        .w_full()
        .h_full()
        .fill(palette.canvas_bg)
        .border(1.0, palette.hairline)
        .child(page_header(&palette, title, subtitle))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .child(sidebar(state, &palette, motion))
                .child(
                    col()
                        .key(KEY_SETTINGS_CONTENT)
                        .grow(1.0)
                        .shrink()
                        .h_full()
                        .px(CONTENT_PAD)
                        .pt(8.0)
                        .pb(10.0)
                        .transition(Transition::none())
                        .child(body),
                ),
        )
}

const fn tab_header(tab: SettingsTab) -> (&'static str, &'static str) {
    match tab {
        SettingsTab::General => (
            "General",
            "Display targeting, reveal timing, and privacy defaults",
        ),
        SettingsTab::MediaAndCalendar => (
            "Media & Calendar",
            "Event-driven music playback and a strictly lazy schedule",
        ),
        SettingsTab::MemoryAndPerformance => (
            "Memory & Performance",
            "Apple Silicon footprint · includes this Settings window",
        ),
    }
}

fn settings_tab_transition(motion: MotionSpec) -> Transition {
    if motion.is_reduced() {
        return Transition::none();
    }
    Transition::offset(0.0, 4.0).springs(SpringPair::new(motion.settings_tab, motion.settings_tab))
}

fn sidebar(state: &SettingsWindowState, palette: &theme::Palette, motion: MotionSpec) -> El {
    let active = state.model.active_tab();
    let phase = state.model.notch_phase();

    // One flat emblem, one hairline: no double bezel and no specular rim.
    let brand_emblem = el()
        .size(34.0, 34.0)
        .radius(8.0)
        .continuous_corners()
        .fill(palette.surface_card)
        .border(1.0, palette.hairline)
        .center()
        .child(icons::icon(
            &icons::GLANCE_MARK_ICON,
            17.0,
            palette.ink_primary,
        ));

    let brand = row()
        .w_full()
        .px(4.0)
        .items_center()
        .gap(10.0)
        .window_drag()
        .child(brand_emblem)
        .child(
            col()
                .gap(1.0)
                .child(
                    text("Glance")
                        .font(theme::heading(15.0, 600.0).lh(18.0))
                        .color(palette.ink_primary)
                        .single_line(),
                )
                .child(
                    text(APP_VERSION_LABEL)
                        .font(theme::number(9.5, 500.0))
                        .color(palette.ink_tertiary)
                        .single_line(),
                ),
        );

    let nav = col()
        .w_full()
        .gap(4.0)
        .child(nav_item(
            palette,
            KEY_SETTINGS_NAV_GENERAL,
            SettingsTab::General,
            "General",
            &icons::SLIDERS_ICON,
            active == SettingsTab::General,
            motion,
        ))
        .child(nav_item(
            palette,
            KEY_SETTINGS_NAV_MEDIA,
            SettingsTab::MediaAndCalendar,
            "Media & Calendar",
            &icons::MUSIC_NOTE_ICON,
            active == SettingsTab::MediaAndCalendar,
            motion,
        ))
        .child(nav_item(
            palette,
            KEY_SETTINGS_NAV_MEMORY,
            SettingsTab::MemoryAndPerformance,
            "Memory",
            &icons::ACTIVITY_ICON,
            active == SettingsTab::MemoryAndPerformance,
            motion,
        ));

    let footer = col()
        .w_full()
        .pt(12.0)
        .px(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.hairline)
        .gap(4.0)
        .child(
            row()
                .items_center()
                .gap(7.0)
                .child(
                    el().size(6.0, 6.0)
                        .radius(3.0)
                        .fill(phase_dot_color(palette, phase)),
                )
                .child(
                    text(phase_label(phase))
                        .font(theme::body(10.5, 500.0))
                        .color(palette.ink_primary)
                        .single_line(),
                ),
        )
        .child(
            text("Native Metal")
                .font(theme::body(9.5, 400.0))
                .color(palette.ink_tertiary)
                .single_line(),
        );

    col()
        .key(KEY_SETTINGS_SIDEBAR)
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(palette.sidebar_bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.hairline)
        .px(14.0)
        .py(18.0)
        .gap(12.0)
        .child(brand)
        .child(hairline(palette.hairline))
        .child(nav)
        .child(spacer())
        .child(footer)
}

fn nav_item(
    palette: &theme::Palette,
    key: &'static str,
    tab: SettingsTab,
    label: &'static str,
    glyph: &'static Icon,
    selected: bool,
    motion: MotionSpec,
) -> El {
    let mut btn = row()
        .key(key)
        .w_full()
        .h(34.0)
        .px(12.0)
        .radius(9.0)
        .continuous_corners()
        .items_center()
        .gap(10.0)
        .hover(if selected {
            palette.accent_hover
        } else {
            palette.surface_raised
        })
        .press_scale(0.98)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(1.5, 1.0, palette.focus)
        .on_press_tx(move |s: &mut SettingsWindowState, tx| {
            s.select_tab(tab, tx);
        });

    if selected {
        btn = btn.fill(palette.accent).child(
            el().key("settings-nav-active-pill")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(9.0)
                .continuous_corners()
                .fill(palette.accent)
                .matched("settings-nav-pill")
                .motion(motion.control),
        );
    }

    btn.child(
        icons::icon(
            glyph,
            14.0,
            if selected {
                palette.on_accent
            } else {
                palette.ink_tertiary
            },
        )
        .paint_order(1),
    )
    .child(
        text(label)
            .font(theme::body(12.5, if selected { 600.0 } else { 500.0 }))
            .color(if selected {
                palette.on_accent
            } else {
                palette.ink_secondary
            })
            .paint_order(1)
            .single_line(),
    )
}

fn page_header(palette: &theme::Palette, title: &'static str, subtitle: &'static str) -> El {
    let close_btn = el()
        .key(KEY_SETTINGS_CLOSE_BTN)
        .label("Close Settings")
        .size(26.0, 26.0)
        .radius(8.0)
        .fill(Color::TRANSPARENT)
        .hover(palette.surface_raised)
        .border(1.0, palette.hairline)
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .no_window_drag()
        .focusable(true)
        .focus_ring(1.5, 1.0, palette.focus)
        .center()
        .on_press_tx(|s: &mut SettingsWindowState, tx| {
            s.request_close(tx);
        })
        .child(icons::icon(&icons::CLOSE_ICON, 10.5, palette.ink_secondary));

    row()
        .key(KEY_SETTINGS_DRAG_HEADER)
        .w_full()
        .items_start()
        .justify_between()
        .px(CONTENT_PAD)
        .pt(10.0)
        .pb(7.0)
        .gap(12.0)
        .window_drag()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(
                    text(title)
                        .font(theme::heading(20.0, 600.0).lh(24.0))
                        .color(palette.ink_primary)
                        .single_line(),
                )
                .child(
                    text(subtitle)
                        .font(theme::body(11.0, 400.0).lh(13.0))
                        .color(palette.ink_secondary)
                        .single_line(),
                ),
        )
        .child(close_btn)
}

fn panel(palette: &theme::Palette) -> El {
    col()
        .w_full()
        .radius(10.0)
        .continuous_corners()
        .fill(palette.surface_card)
        .border(1.0, palette.hairline)
}

fn section_kicker(palette: &theme::Palette, label: &'static str) -> El {
    text(label)
        .font(theme::body(9.5, 600.0).tracking(0.8))
        .color(palette.ink_tertiary)
        .single_line()
}

fn setting_row(
    palette: &theme::Palette,
    title: &'static str,
    detail: &'static str,
    control: El,
) -> El {
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(14.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(1.0)
                .child(
                    text(title)
                        .font(theme::body(12.0, 500.0))
                        .color(palette.ink_primary)
                        .single_line(),
                )
                .child(
                    text(detail)
                        .font(theme::body(10.0, 400.0))
                        .color(palette.ink_secondary)
                        .truncate(),
                ),
        )
        .child(control)
}

fn tag(palette: &theme::Palette, label: &'static str) -> El {
    el().px(7.0)
        .py(2.0)
        .radius(8.0)
        .fill(palette.surface_raised)
        .child(
            text(label)
                .font(theme::body(9.0, 600.0))
                .color(palette.ink_secondary)
                .single_line(),
        )
}

fn status_chip(
    palette: &theme::Palette,
    key: Option<&'static str>,
    dot: Color,
    label: impl Into<String>,
    tone: Color,
) -> El {
    let mut chip = row()
        .px(8.0)
        .py(3.0)
        .radius(8.0)
        .fill(palette.surface_raised)
        .items_center()
        .gap(5.5);
    if let Some(key) = key {
        chip = chip.key(key);
    }
    chip.child(el().size(5.5, 5.5).radius(2.75).fill(dot))
        .child(
            text(label)
                .font(theme::body(9.5, 500.0))
                .color(tone)
                .single_line(),
        )
}

fn toggle_switch(
    palette: &theme::Palette,
    key: &'static str,
    label: &'static str,
    checked: bool,
    motion: MotionSpec,
    on_toggle: impl Fn(&mut SettingsWindowState, &mut Tx) + 'static,
) -> El {
    let track_fill = if checked {
        palette.accent
    } else {
        palette.surface_well
    };
    let track_border = if checked {
        palette.accent
    } else {
        palette.hairline
    };
    let knob_x = if checked { 18.0 } else { 3.0 };

    el().key(key)
        .label(label)
        .size(40.0, 24.0)
        .radius(12.0)
        .fill(track_fill)
        .border(1.0, track_border)
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(1.5, 1.0, palette.focus)
        .checked(checked)
        .on_press_tx(on_toggle)
        .child({
            let mut knob = el()
                .key(format!("{key}-knob"))
                .absolute(knob_x, 3.0)
                .size(18.0, 18.0)
                .radius(9.0)
                .fill(palette.knob)
                .motion(motion.toggle);
            if !checked {
                knob = knob.border(1.0, palette.ink_tertiary.alpha(0.30));
            }
            knob
        })
}

fn general_tab(state: &SettingsWindowState, palette: &theme::Palette, motion: MotionSpec) -> El {
    let cfg = state.model.config();
    let displays = state.model.displays();
    let preferred_uuid = cfg.preferred_display_uuid.as_deref();

    // Full-width compact display selector rows so long macOS display names like
    // "Built-in Liquid Retina XDR" never truncate awkwardly.
    let mut display_rows = col().w_full().gap(3.0);
    let auto_selected = preferred_uuid.is_none();
    display_rows = display_rows.child(display_option_row(
        palette,
        KEY_SETTINGS_DISPLAY_AUTO,
        "Primary (Auto)",
        "System main display",
        false,
        auto_selected,
        None,
    ));

    for disp in displays.iter() {
        let name = disp
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or("Display");
        let dims = format!("{} × {}", disp.frame.width as u32, disp.frame.height as u32);
        let selected = preferred_uuid.is_some_and(|u| u.eq_ignore_ascii_case(&disp.uuid));
        let key = format!("settings-display-{}", disp.uuid);
        display_rows = display_rows.child(display_option_row(
            palette,
            key,
            name,
            &dims,
            disp.safe_area_top > 0.0,
            selected,
            Some(disp.uuid.clone()),
        ));
    }

    let display_section = col()
        .w_full()
        .gap(4.25)
        .child(section_kicker(palette, "DISPLAY & VISIBILITY"))
        .child(display_rows)
        .child(hairline(palette.hairline))
        .child(setting_row(
            palette,
            "Auto-Switch Display",
            "Follow the active display on disconnect",
            toggle_switch(
                palette,
                KEY_SETTINGS_TOGGLE_AUTO_SWITCH,
                "Auto-Switch Display",
                cfg.auto_switch_display,
                motion,
                |s, _tx| {
                    let next = !s.model.config().auto_switch_display;
                    let act = s.model.set_auto_switch_display(next);
                    s.emit(act);
                },
            ),
        ))
        .child(hairline(palette.hairline))
        .child(setting_row(
            palette,
            "Full-Screen Auto-Hide",
            "Hide the compact pill in full-screen apps",
            fullscreen_segmented_control(palette, cfg.fullscreen_auto_hide, motion),
        ));

    let hover_ms = cfg.hover_delay_ms;
    let hover_frac = (hover_ms as f32 / HOVER_DELAY_MS_MAX as f32).clamp(0.0, 1.0);
    let fill_w = hover_frac * HOVER_SLIDER_WIDTH;
    let thumb_x = (fill_w - 7.0).clamp(0.0, HOVER_SLIDER_WIDTH - 14.0);

    let hover_control = row()
        .items_center()
        .gap(6.0)
        .child(step_nudge_button(
            palette,
            KEY_SETTINGS_HOVER_DEC,
            "Decrease Hover Reveal Delay",
            "−",
            move |s| {
                let cur = s.model.config().hover_delay_ms;
                let next = cur.saturating_sub(HOVER_DELAY_STEP_MS);
                let act = s.model.set_hover_delay_ms(next);
                s.emit(act);
            },
        ))
        .child(
            el().key(KEY_SETTINGS_HOVER_SLIDER)
                .label("Hover Reveal Delay")
                .w(HOVER_SLIDER_WIDTH)
                .h(22.0)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .focus_ring(1.5, 1.0, palette.focus)
                .on_drag(|s: &mut SettingsWindowState, drag: &mut Drag, _tx| {
                    s.handle_hover_slider_drag(drag);
                })
                .child(
                    el().absolute(0.0, 8.5)
                        .w(HOVER_SLIDER_WIDTH)
                        .h(5.0)
                        .radius(2.5)
                        .fill(palette.surface_well),
                )
                .child(
                    el().absolute(0.0, 8.5)
                        .w(fill_w.max(0.0))
                        .h(5.0)
                        .radius(2.5)
                        .fill(palette.accent),
                )
                .child(
                    el().absolute(thumb_x, 4.0)
                        .size(14.0, 14.0)
                        .radius(7.0)
                        .fill(palette.knob)
                        .border(1.0, palette.hairline),
                ),
        )
        .child(step_nudge_button(
            palette,
            KEY_SETTINGS_HOVER_INC,
            "Increase Hover Reveal Delay",
            "+",
            move |s| {
                let cur = s.model.config().hover_delay_ms;
                let next = (cur + HOVER_DELAY_STEP_MS).min(HOVER_DELAY_MS_MAX);
                let act = s.model.set_hover_delay_ms(next);
                s.emit(act);
            },
        ))
        .child(
            text(format!("{hover_ms} ms"))
                .font(theme::number(10.5, 600.0))
                .color(palette.ink_primary)
                .w(46.0)
                .align(Align::End)
                .single_line(),
        );

    let timing_section = col()
        .w_full()
        .gap(4.25)
        .child(section_kicker(palette, "TIMING & DORMANCY"))
        .child(setting_row(
            palette,
            "Hover Reveal Delay",
            "Delay before hover opens Glance",
            hover_control,
        ))
        .child(hairline(palette.hairline))
        .child(setting_row(
            palette,
            "Deep Dormant Timeout",
            "Release Metal after a quiet period",
            dormant_presets_control(palette, cfg.deep_dormant_secs, motion),
        ))
        .child(hairline(palette.hairline))
        .child(setting_row(
            palette,
            "Animation Speed",
            if motion.is_reduced() {
                "Reduce Motion is on"
            } else {
                "Tap the track to preview"
            },
            motion_speed_control(state, palette, motion),
        ));

    let privacy_section = col()
        .w_full()
        .gap(4.25)
        .child(section_kicker(palette, "PRIVACY & SYSTEM"))
        .child(setting_row(
            palette,
            "Exclude from Screen Capture",
            "Omit Glance from screenshots and recordings",
            toggle_switch(
                palette,
                KEY_SETTINGS_TOGGLE_CAPTURE,
                "Exclude from Screen Capture",
                cfg.exclude_from_capture,
                motion,
                |s, _tx| {
                    let next = !s.model.config().exclude_from_capture;
                    let act = s.model.set_exclude_from_capture(next);
                    s.emit(act);
                },
            ),
        ))
        .child(hairline(palette.hairline))
        .child(setting_row(
            palette,
            "Show Menu Bar Icon",
            "Keep the template icon in the menu bar",
            toggle_switch(
                palette,
                KEY_SETTINGS_TOGGLE_MENUBAR,
                "Show Menu Bar Icon",
                cfg.show_menu_bar_icon,
                motion,
                |s, _tx| {
                    let next = !s.model.config().show_menu_bar_icon;
                    let act = s.model.set_show_menu_bar_icon(next);
                    s.emit(act);
                },
            ),
        ));

    col().key("settings-tab-general").w_full().grow(1.0).child(
        panel(palette)
            .px(20.0)
            .py(7.0)
            .child(display_section)
            .child(el().h(14.0))
            .child(timing_section)
            .child(el().h(14.0))
            .child(privacy_section),
    )
}

fn display_option_row(
    palette: &theme::Palette,
    key: impl Into<String>,
    title: &str,
    meta: &str,
    has_notch: bool,
    selected: bool,
    target_uuid: Option<String>,
) -> El {
    let radio = if selected {
        el().size(14.0, 14.0)
            .radius(7.0)
            .fill(palette.accent)
            .center()
            .child(el().size(5.0, 5.0).radius(2.5).fill(palette.on_accent))
    } else {
        el().size(14.0, 14.0)
            .radius(7.0)
            .border(1.25, palette.ink_tertiary)
    };

    let selected_fill = palette.wash(palette.accent, if palette.is_dark { 0.18 } else { 0.14 });
    let selected_hover = palette.wash(palette.accent, if palette.is_dark { 0.24 } else { 0.20 });

    let mut r = row()
        .key(key)
        .w_full()
        .h(23.5)
        .px(8.0)
        .radius(9.0)
        .continuous_corners()
        .fill(if selected {
            selected_fill
        } else {
            Color::TRANSPARENT
        })
        .hover(if selected {
            selected_hover
        } else {
            palette.surface_raised
        })
        .press_scale(0.985)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(1.5, 1.0, palette.focus)
        .items_center()
        .gap(8.0)
        .checked(selected)
        .on_press_tx(move |s: &mut SettingsWindowState, _tx| {
            let act = s.model.select_display(target_uuid.clone());
            s.emit(act);
        })
        .child(radio)
        .child(icons::icon(
            &icons::DISPLAY_ICON,
            12.0,
            if selected {
                palette.ink_primary
            } else {
                palette.ink_tertiary
            },
        ))
        .child(
            text(title)
                .font(theme::body(11.5, if selected { 600.0 } else { 500.0 }))
                .color(if selected {
                    palette.ink_primary
                } else {
                    palette.ink_secondary
                })
                .truncate(),
        )
        .child(spacer());

    if has_notch {
        r = r.child(tag(palette, "Notch"));
    }

    r.child(
        text(meta)
            .font(theme::body(9.5, 400.0))
            .color(palette.ink_tertiary)
            .single_line(),
    )
}

fn fullscreen_segmented_control(
    palette: &theme::Palette,
    current: FullscreenAutoHide,
    motion: MotionSpec,
) -> El {
    let opts = [
        (KEY_SETTINGS_FS_NEVER, FullscreenAutoHide::Never, "Never"),
        (
            KEY_SETTINGS_FS_NOW_PLAYING,
            FullscreenAutoHide::NowPlayingOnly,
            "Now Playing",
        ),
        (
            KEY_SETTINGS_FS_ANY_APP,
            FullscreenAutoHide::AnyApp,
            "Any App",
        ),
    ];

    let mut seg = segmented_track(palette);

    for (key, policy, label) in opts {
        let active = current == policy;
        let mut item = el()
            .key(key)
            .px(9.0)
            .py(4.0)
            .radius(8.0)
            .press_scale(0.96)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .checked(active)
            .focus_ring(1.5, 1.0, palette.focus)
            .on_press_tx(move |s: &mut SettingsWindowState, _tx| {
                let act = s.model.set_fullscreen_auto_hide(policy);
                s.emit(act);
            });
        if active {
            item = item.child(
                el().key("settings-fs-active-pill")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(8.0)
                    .fill(palette.surface_card)
                    .border(1.0, palette.hairline)
                    .matched("settings-fs-pill")
                    .motion(motion.control),
            );
        } else {
            item = item.hover(palette.surface_raised);
        }
        item = item.child(
            text(label)
                .font(theme::body(10.0, if active { 600.0 } else { 500.0 }))
                .color(if active {
                    palette.ink_primary
                } else {
                    palette.ink_secondary
                })
                .paint_order(1)
                .single_line(),
        );
        seg = seg.child(item);
    }

    seg
}

fn dormant_presets_control(palette: &theme::Palette, current_secs: u64, motion: MotionSpec) -> El {
    let keys = [
        KEY_SETTINGS_DORMANT_15,
        KEY_SETTINGS_DORMANT_30,
        KEY_SETTINGS_DORMANT_60,
        KEY_SETTINGS_DORMANT_120,
        KEY_SETTINGS_DORMANT_300,
    ];
    let labels = ["15s", "30s", "60s", "2m", "5m"];

    let mut seg = segmented_track(palette);
    for ((&secs, key), label) in DEEP_DORMANT_PRESETS_SECS.iter().zip(keys).zip(labels) {
        let active = current_secs == secs;
        let mut item = el()
            .key(key)
            .px(8.0)
            .py(4.0)
            .radius(8.0)
            .press_scale(0.96)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .checked(active)
            .focus_ring(1.5, 1.0, palette.focus)
            .on_press_tx(move |s: &mut SettingsWindowState, _tx| {
                let act = s.model.set_deep_dormant_secs(secs);
                s.emit(act);
            });
        if active {
            item = item.child(
                el().key("settings-dormant-active-pill")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(8.0)
                    .fill(palette.surface_card)
                    .border(1.0, palette.hairline)
                    .matched("settings-dormant-pill")
                    .motion(motion.control),
            );
        } else {
            item = item.hover(palette.surface_raised);
        }
        item = item.child(
            text(label)
                .font(theme::body(10.0, if active { 600.0 } else { 500.0 }))
                .color(if active {
                    palette.ink_primary
                } else {
                    palette.ink_secondary
                })
                .paint_order(1)
                .single_line(),
        );
        seg = seg.child(item);
    }
    seg
}

fn motion_speed_control(
    state: &SettingsWindowState,
    palette: &theme::Palette,
    motion: MotionSpec,
) -> El {
    let current = state.model.config().motion_speed;
    let reduced = motion.is_reduced();
    let active_tier = current.tier();
    let mut seg = segmented_track(palette);

    for tier in MotionSpeedTier::ALL {
        let key = match tier {
            MotionSpeedTier::Calm => KEY_SETTINGS_MOTION_CALM,
            MotionSpeedTier::Balanced => KEY_SETTINGS_MOTION_BALANCED,
            MotionSpeedTier::Snappy => KEY_SETTINGS_MOTION_SNAPPY,
        };
        let active = active_tier == tier;
        let mut item = el().key(key).px(9.0).py(4.0).radius(8.0);
        if reduced {
            item = item.cursor(Cursor::Default).disabled(true);
        } else {
            item = item
                .press_scale(0.96)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .checked(active)
                .focus_ring(1.5, 1.0, palette.focus)
                .on_press_tx(move |s: &mut SettingsWindowState, _tx| {
                    let act = s.model.set_motion_speed_tier(tier);
                    s.emit(act);
                });
        }
        if active {
            item = item.child(
                el().key("settings-motion-active-pill")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(8.0)
                    .fill(palette.surface_card)
                    .border(1.0, palette.hairline)
                    .matched("settings-motion-pill")
                    .motion(motion.control),
            );
        } else if !reduced {
            item = item.hover(palette.surface_raised);
        }
        item = item.child(
            text(tier.label())
                .font(theme::body(10.0, if active { 600.0 } else { 500.0 }))
                .color(if reduced {
                    palette.ink_tertiary
                } else if active {
                    palette.ink_primary
                } else {
                    palette.ink_secondary
                })
                .paint_order(1)
                .single_line(),
        );
        seg = seg.child(item);
    }

    let mut control = row().items_center().gap(6.0).child(seg).child(
        text(format!("{:.1}×", current.get()))
            .key(KEY_SETTINGS_MOTION_SPEED_VALUE)
            .font(theme::number(10.5, 600.0))
            .color(if reduced {
                palette.ink_tertiary
            } else {
                palette.ink_primary
            })
            .w(34.0)
            .align(Align::End)
            .single_line(),
    );
    if reduced {
        control = control.child(
            text("Locked")
                .key(KEY_SETTINGS_MOTION_REDUCE_NOTE)
                .font(theme::body(9.0, 500.0))
                .color(palette.status_sand)
                .single_line(),
        );
    } else {
        control = control.child(motion_preview_control(state, palette, motion));
    }
    control
}

fn motion_preview_control(
    state: &SettingsWindowState,
    palette: &theme::Palette,
    motion: MotionSpec,
) -> El {
    let mut track = row()
        .key(KEY_SETTINGS_MOTION_PREVIEW)
        .label("Preview Animation Speed")
        .size(48.0, 22.0)
        .padding(3.0)
        .radius(8.0)
        .fill(palette.surface_well)
        .hover(palette.surface_raised)
        .border(1.0, palette.hairline)
        .items_center()
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(1.5, 1.0, palette.focus)
        .on_press_tx(|s: &mut SettingsWindowState, _tx| {
            s.toggle_motion_preview();
        });

    let knob = el()
        .key(KEY_SETTINGS_MOTION_PREVIEW_KNOB)
        .size(16.0, 16.0)
        .radius(8.0)
        .fill(if state.motion_preview_on {
            palette.accent
        } else {
            palette.knob
        })
        .border(
            1.0,
            if state.motion_preview_on {
                palette.accent
            } else {
                palette.ink_tertiary.alpha(0.30)
            },
        )
        .motion(motion.control);

    if state.motion_preview_on {
        track = track.child(spacer()).child(knob);
    } else {
        track = track.child(knob).child(spacer());
    }
    track
}

fn step_nudge_button(
    palette: &theme::Palette,
    key: &'static str,
    label: &'static str,
    symbol: &'static str,
    on_press: impl Fn(&mut SettingsWindowState) + 'static,
) -> El {
    el().key(key)
        .label(label)
        .size(24.0, 24.0)
        .radius(8.0)
        .fill(palette.surface_raised)
        .hover(palette.wash(palette.accent, 0.16))
        .border(1.0, palette.hairline)
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(1.5, 1.0, palette.focus)
        .center()
        .on_press(on_press)
        .child(
            text(symbol)
                .font(theme::body(12.0, 600.0))
                .color(palette.ink_primary)
                .single_line(),
        )
}

fn media_and_calendar_tab(
    state: &SettingsWindowState,
    palette: &theme::Palette,
    motion: MotionSpec,
) -> El {
    let cfg = state.model.config();
    let auth = state.model.calendar_auth();
    let helper = state.model.media_helper();

    let (helper_label, helper_tone, helper_note) = match helper.status {
        glance_core::media_adapter::MediaHelperStatus::Disabled => (
            "Media helper is off".to_string(),
            palette.ink_tertiary,
            "No helper process starts until a media source plays.",
        ),
        glance_core::media_adapter::MediaHelperStatus::Idle => (
            "Helper stopped".to_string(),
            palette.status_sage,
            "Starts when browser or system audio plays.",
        ),
        glance_core::media_adapter::MediaHelperStatus::Starting => (
            "Starting helper…".to_string(),
            palette.status_sand,
            "Waiting for the first now-playing snapshot.",
        ),
        glance_core::media_adapter::MediaHelperStatus::Probing => (
            "Probing now playing…".to_string(),
            palette.status_sand,
            "Looking for the active track after the notch opened.",
        ),
        glance_core::media_adapter::MediaHelperStatus::Active => (
            helper
                .memory_bytes
                .map(|bytes| format!("Active · {} helper", format_compact_bytes(bytes)))
                .unwrap_or_else(|| "Active · measuring helper".to_string()),
            palette.status_sage,
            "Stops after an idle grace when playback ends.",
        ),
        glance_core::media_adapter::MediaHelperStatus::Unavailable => (
            format!(
                "Unavailable · {}",
                helper.detail.as_deref().unwrap_or("adapter failed")
            ),
            palette.status_clay,
            "Glance retries when audio starts again.",
        ),
    };
    let helper_dot = if helper.status == glance_core::media_adapter::MediaHelperStatus::Disabled {
        palette.ink_tertiary
    } else {
        helper_tone
    };

    let media_section = col()
        .w_full()
        .gap(7.0)
        .child(section_kicker(palette, "MEDIA SOURCES"))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    row()
                        .items_center()
                        .gap(10.0)
                        .child(
                            el().size(34.0, 34.0)
                                .radius(8.0)
                                .continuous_corners()
                                .fill(palette.surface_raised)
                                .center()
                                .child(icons::icon(
                                    &icons::MUSIC_NOTE_ICON,
                                    15.0,
                                    palette.ink_primary,
                                )),
                        )
                        .child(
                            col()
                                .gap(1.0)
                                .child(
                                    text("Apple Music & Spotify")
                                        .font(theme::body(12.5, 600.0))
                                        .color(palette.ink_primary)
                                        .single_line(),
                                )
                                .child(
                                    text("Now Playing · 126 KB artwork cap")
                                        .font(theme::body(10.0, 400.0))
                                        .color(palette.ink_secondary)
                                        .single_line(),
                                ),
                        ),
                )
                .child(tag(palette, "On-device")),
        )
        .child(hairline(palette.hairline))
        .child(setting_row(
            palette,
            "Browser & System Media",
            "Browser and player Now Playing via the BSD-3 adapter",
            toggle_switch(
                palette,
                KEY_SETTINGS_TOGGLE_MEDIAREMOTE,
                "Browser & System Media",
                cfg.universal_media_remote,
                motion,
                |s, _tx| {
                    let next = !s.model.config().universal_media_remote;
                    let act = s.model.set_universal_media_remote(next);
                    s.emit(act);
                },
            ),
        ))
        .child(
            row()
                .key(KEY_SETTINGS_MEDIA_HELPER_STATUS)
                .w_full()
                .items_center()
                .gap(6.0)
                .child(el().size(5.5, 5.5).radius(2.75).fill(helper_dot))
                .child(
                    text(helper_label)
                        .font(theme::body(10.0, 500.0))
                        .color(helper_tone)
                        .truncate(),
                ),
        )
        .child(
            text(helper_note)
                .font(theme::body(9.5, 400.0))
                .color(palette.ink_secondary)
                .single_line(),
        );

    let (auth_label, auth_dot, auth_tone) = match auth {
        CalendarAuthStatus::Disabled => ("Unloaded", palette.ink_tertiary, palette.ink_tertiary),
        CalendarAuthStatus::NotDetermined => {
            ("Not Determined", palette.status_sand, palette.status_sand)
        }
        CalendarAuthStatus::Authorized => ("Authorized", palette.status_sage, palette.status_sage),
        CalendarAuthStatus::Denied => ("Denied", palette.status_clay, palette.status_clay),
    };

    let auth_cta = match auth {
        CalendarAuthStatus::NotDetermined => primary_button(
            palette,
            KEY_SETTINGS_CALENDAR_REQUEST_BTN,
            "Request Access",
            None,
            |s, _tx| {
                let act = s.model.request_calendar_access();
                if act.is_some() {
                    // `RequestCalendarAccess` only drives the EventKit prompt; persist the
                    // now-enabled calendar preference so it survives a restart.
                    let cfg = s.model.config().clone();
                    s.emit(Some(SettingsAction::ConfigChanged(Box::new(cfg))));
                }
                s.emit(act);
            },
        ),
        CalendarAuthStatus::Denied => secondary_button(
            palette,
            KEY_SETTINGS_CALENDAR_PRIVACY_BTN,
            "Open Privacy Settings",
            |_s, tx| {
                if tx.open_url(PRIVACY_CALENDARS_URL).is_err() {
                    // Headless runtimes may not expose a URL opener.
                }
            },
        ),
        CalendarAuthStatus::Authorized => status_chip(
            palette,
            None,
            palette.status_sage,
            "Connected",
            palette.status_sage,
        ),
        CalendarAuthStatus::Disabled => tag(palette, "EventKit off"),
    };

    let calendar_note = match auth {
        CalendarAuthStatus::Disabled => "EventKit stays unloaded while this is off.",
        CalendarAuthStatus::NotDetermined => "macOS asks only when you request access.",
        CalendarAuthStatus::Authorized => "Reads the local calendar only; no network.",
        CalendarAuthStatus::Denied => "Enable Calendar access in System Settings to restore it.",
    };

    let calendar_section = col()
        .w_full()
        .gap(7.0)
        .child(section_kicker(palette, "CALENDAR & REMINDERS"))
        .child(setting_row(
            palette,
            "Today's Schedule & Reminders",
            "Events and inline reminders in the expanded notch",
            toggle_switch(
                palette,
                KEY_SETTINGS_TOGGLE_CALENDAR,
                "Today's Schedule & Reminders",
                cfg.calendar_enabled,
                motion,
                |s, _tx| {
                    let next = !s.model.config().calendar_enabled;
                    let act = s.model.set_calendar_enabled(next);
                    s.emit(act);
                },
            ),
        ))
        .child(hairline(palette.hairline))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(
                            text("EventKit")
                                .font(theme::body(11.0, 500.0))
                                .color(palette.ink_secondary)
                                .single_line(),
                        )
                        .child(status_chip(
                            palette,
                            Some(KEY_SETTINGS_CALENDAR_AUTH_BADGE),
                            auth_dot,
                            auth_label,
                            auth_tone,
                        )),
                )
                .child(auth_cta),
        )
        .child(
            text(calendar_note)
                .font(theme::body(9.5, 400.0))
                .color(palette.ink_secondary)
                .single_line(),
        );

    col()
        .key("settings-tab-media-calendar")
        .w_full()
        .grow(1.0)
        .child(
            panel(palette)
                .px(20.0)
                .py(18.0)
                .child(media_section)
                .child(el().h(20.0))
                .child(calendar_section),
        )
}

fn memory_and_performance_tab(state: &SettingsWindowState, palette: &theme::Palette) -> El {
    let t = state.model.telemetry();
    let measuring = state.is_measuring();
    let displayed_mb = state.displayed_current_mb();
    // Settings is visible and part of the footprint, so its cockpit uses the 55 MB
    // Settings-open budget. The notch phase remains a separate badge.
    let settings_ceiling_mb = state.memory_budget_ceiling_mb();
    let health = state.memory_budget_health();
    // While measuring, nothing derived from the immediate sample is presented as the current
    // footprint or budget health: the status dot and cockpit bar stay neutral.
    let health_tint = if measuring {
        palette.ink_tertiary
    } else {
        health_color(palette, health)
    };
    let ratio = if measuring {
        0.0
    } else {
        state.memory_budget_ratio().clamp(0.0, 1.0) as f32
    };

    let bar_fill_w = if measuring {
        0.0
    } else {
        (COCKPIT_BAR_WIDTH * ratio).clamp(
            if t.footprint_bytes > 0 { 4.0 } else { 0.0 },
            COCKPIT_BAR_WIDTH,
        )
    };

    let footprint_value = displayed_mb.map_or_else(
        || MEASURING_FOOTPRINT_LABEL.to_string(),
        |mb| format!("{mb:.1} MB"),
    );
    let footprint_tone = if measuring {
        palette.ink_secondary
    } else {
        palette.ink_primary
    };
    let settle_note = if measuring {
        "First-paint peak excluded · settles in 2.5 s"
    } else {
        "Settled after 2.5 s · Refresh re-samples"
    };

    let trim_btn = primary_button(
        palette,
        KEY_SETTINGS_BTN_FORCE_DEEP_DORMANT,
        "Trim & Park Now",
        Some(&icons::PARK_ICON),
        |s, tx| {
            s.trigger_force_deep_dormant(tx);
        },
    );
    let refresh_btn = secondary_button(palette, KEY_SETTINGS_BTN_REFRESH, "Refresh", |s, tx| {
        s.refresh_telemetry(tx);
    });

    let cockpit_upper = col()
        .w_full()
        .px(20.0)
        .pt(16.0)
        .pb(12.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .items_end()
                .justify_between()
                .gap(16.0)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(2.0)
                        .child(section_kicker(palette, CURRENT_FOOTPRINT_LABEL))
                        .child(
                            text(footprint_value)
                                .key(KEY_SETTINGS_MEMORY_FOOTPRINT)
                                .font(theme::number(30.0, 600.0).lh(34.0))
                                .color(footprint_tone)
                                .single_line(),
                        )
                        .child(
                            text(settle_note)
                                .font(theme::body(10.0, 400.0))
                                .color(palette.ink_secondary)
                                .single_line(),
                        ),
                )
                .child(
                    col()
                        .items_end()
                        .gap(5.0)
                        .child(
                            row()
                                .items_center()
                                .gap(8.0)
                                .child(status_chip(
                                    palette,
                                    Some(KEY_SETTINGS_MEMORY_PHASE_BADGE),
                                    health_tint,
                                    format!("Notch: {}", phase_label(t.phase)),
                                    palette.ink_primary,
                                ))
                                .child(
                                    text(format!("≤ {settings_ceiling_mb:.0} MB"))
                                        .font(theme::number(10.0, 500.0))
                                        .color(palette.ink_tertiary)
                                        .single_line(),
                                ),
                        )
                        .child(
                            row()
                                .items_center()
                                .gap(6.0)
                                .child(refresh_btn)
                                .child(trim_btn),
                        ),
                ),
        )
        .child(
            el().w(COCKPIT_BAR_WIDTH)
                .h(6.0)
                .radius(3.0)
                .fill(palette.surface_well)
                .child(el().w(bar_fill_w).h(6.0).radius(3.0).fill(health_tint)),
        );

    let stat_divider = || el().w(1.0).h(28.0).fill(palette.hairline);

    let cockpit_stats = row()
        .w_full()
        .px(10.0)
        .py(10.0)
        .items_center()
        .child(cockpit_stat_col(
            palette,
            KEY_SETTINGS_STAT_PEAK,
            LIFETIME_PEAK_LABEL,
            format_mb(t.footprint_peak_bytes),
        ))
        .child(stat_divider())
        .child(cockpit_stat_col(
            palette,
            KEY_SETTINGS_STAT_RESIDENT,
            "Resident",
            format_mb(t.resident_bytes),
        ))
        .child(stat_divider())
        .child(cockpit_stat_col(
            palette,
            KEY_SETTINGS_STAT_CPU,
            "CPU",
            format!("{:.2}%", t.cpu_pct),
        ))
        .child(stat_divider())
        .child(cockpit_stat_col(
            palette,
            KEY_SETTINGS_STAT_FDS,
            "Open FDs",
            t.open_fds.to_string(),
        ));

    let cockpit_panel = panel(palette)
        .child(cockpit_upper)
        .child(hairline(palette.hairline))
        .child(cockpit_stats);

    let total_ref = t.footprint_bytes.max(1) as f64;
    let unaccounted_bytes = t.unaccounted_non_neg_bytes();

    let breakdown_panel = panel(palette)
        .px(20.0)
        .py(14.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .pb(2.0)
                .child(section_kicker(palette, "SUBSYSTEM BREAKDOWN"))
                .child(
                    text("On-demand sample · Refresh")
                        .font(theme::body(9.5, 400.0))
                        .color(palette.ink_tertiary)
                        .single_line(),
                ),
        )
        .child(subsystem_bar_row(
            palette,
            "Rust Heap",
            t.heap_live_bytes,
            (t.heap_live_bytes as f64 / total_ref) as f32,
            palette.wash(palette.accent, 0.90),
        ))
        .child(hairline(palette.hairline))
        .child(subsystem_bar_row(
            palette,
            "Album Artwork",
            t.artwork_bytes,
            (t.artwork_bytes as f64 / V1MemoryCeilings::ARTWORK_MAX_BYTES as f64) as f32,
            palette.wash(palette.ink_secondary, 0.55),
        ))
        .child(hairline(palette.hairline))
        .child(subsystem_bar_row(
            palette,
            "Shelf Thumbnails",
            t.shelf_thumbnail_bytes,
            (t.shelf_thumbnail_bytes as f64 / V1MemoryCeilings::SHELF_THUMBNAILS_MAX_BYTES as f64)
                as f32,
            palette.wash(palette.ink_tertiary, 0.55),
        ))
        .child(hairline(palette.hairline))
        .child(subsystem_bar_row(
            palette,
            "OS & Metal Runtime",
            unaccounted_bytes,
            (unaccounted_bytes as f64 / total_ref) as f32,
            palette.wash(palette.ink_secondary, 0.30),
        ))
        .child(hairline(palette.hairline))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .child(budget_ledger_item(
                    palette,
                    format!("Deep ≤ {:.0}", V1MemoryCeilings::DEEP_DORMANT_MB),
                    t.phase == NotchPhase::DeepDormant,
                ))
                .child(ledger_sep(palette))
                .child(budget_ledger_item(
                    palette,
                    format!("Warm ≤ {:.0}", V1MemoryCeilings::WARM_DORMANT_MB),
                    t.phase == NotchPhase::WarmDormant,
                ))
                .child(ledger_sep(palette))
                .child(budget_ledger_item(
                    palette,
                    format!("Compact ≤ {:.0}", V1MemoryCeilings::COMPACT_MUSIC_MB),
                    t.phase == NotchPhase::CompactPill,
                ))
                .child(ledger_sep(palette))
                .child(budget_ledger_item(
                    palette,
                    format!("Expanded ≤ {:.0} MB", V1MemoryCeilings::EXPANDED_MB),
                    t.phase == NotchPhase::ExpandedNotch,
                )),
        )
        .child(
            text(format!(
                "Unaccounted Δ {:+} KB since open · growth is the leak signal",
                state.unaccounted_delta_bytes() / 1024
            ))
            .font(theme::body(9.0, 400.0))
            .color(palette.ink_tertiary)
            .single_line(),
        );

    col()
        .key("settings-tab-memory")
        .w_full()
        .grow(1.0)
        .gap(10.0)
        .child(cockpit_panel)
        .child(breakdown_panel)
}

fn cockpit_stat_col(
    palette: &theme::Palette,
    key: &'static str,
    label: &'static str,
    value: String,
) -> El {
    col()
        .key(key)
        .grow(1.0)
        .shrink()
        .px(10.0)
        .gap(2.0)
        .child(
            text(label)
                .font(theme::body(9.5, 500.0))
                .color(palette.ink_secondary)
                .single_line(),
        )
        .child(
            text(value)
                .font(theme::number(13.5, 600.0))
                .color(palette.ink_primary)
                .single_line(),
        )
}

fn subsystem_bar_row(
    palette: &theme::Palette,
    label: &'static str,
    bytes: u64,
    fraction: f32,
    tint: Color,
) -> El {
    let clamped = fraction.clamp(0.0, 1.0);
    let fill_w = if bytes == 0 {
        0.0
    } else {
        (SUBSYSTEM_BAR_WIDTH * clamped).clamp(3.0, SUBSYSTEM_BAR_WIDTH)
    };

    row()
        .w_full()
        .h(22.0)
        .items_center()
        .gap(10.0)
        .child(
            text(label)
                .font(theme::body(11.0, 500.0))
                .color(palette.ink_secondary)
                .w(150.0)
                .truncate(),
        )
        .child(
            el().w(SUBSYSTEM_BAR_WIDTH)
                .h(5.0)
                .radius(2.5)
                .fill(palette.surface_well)
                .child(el().w(fill_w).h(5.0).radius(2.5).fill(tint)),
        )
        .child(
            text(format_compact_bytes(bytes))
                .font(theme::number(10.5, 600.0))
                .color(palette.ink_primary)
                .grow(1.0)
                .align(Align::End)
                .single_line(),
        )
}

fn ledger_sep(palette: &theme::Palette) -> El {
    text("·")
        .font(theme::body(10.0, 500.0))
        .color(palette.ink_tertiary)
        .single_line()
}

fn budget_ledger_item(palette: &theme::Palette, label: impl Into<String>, active: bool) -> El {
    text(label)
        .font(theme::number(9.5, if active { 600.0 } else { 400.0 }))
        .color(if active {
            palette.ink_primary
        } else {
            palette.ink_tertiary
        })
        .single_line()
}

fn segmented_track(palette: &theme::Palette) -> El {
    row()
        .padding(3.0)
        .radius(9.0)
        .fill(palette.surface_well)
        .border(1.0, palette.hairline)
        .items_center()
        .gap(2.0)
}

fn primary_button(
    palette: &theme::Palette,
    key: &'static str,
    label: &'static str,
    icon: Option<&'static Icon>,
    on_press: impl Fn(&mut SettingsWindowState, &mut Tx) + 'static,
) -> El {
    let mut button = row()
        .key(key)
        .px(13.0)
        .py(6.0)
        .radius(9.0)
        .continuous_corners()
        .fill(palette.accent)
        .hover(palette.accent_hover)
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(1.5, 1.0, palette.focus)
        .items_center()
        .gap(7.0)
        .on_press_tx(on_press);
    if let Some(icon) = icon {
        button = button.child(
            el().size(18.0, 18.0)
                .radius(6.0)
                .fill(palette.wash(palette.on_accent, 0.12))
                .center()
                .child(icons::icon(icon, 10.5, palette.on_accent)),
        );
    }
    button.child(
        text(label)
            .font(theme::body(11.0, 600.0))
            .color(palette.on_accent)
            .single_line(),
    )
}

fn secondary_button(
    palette: &theme::Palette,
    key: &'static str,
    label: &'static str,
    on_press: impl Fn(&mut SettingsWindowState, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .px(11.0)
        .py(6.0)
        .radius(9.0)
        .continuous_corners()
        .fill(palette.surface_raised)
        .border(1.0, palette.hairline)
        .hover(palette.wash(palette.accent, 0.14))
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(1.5, 1.0, palette.focus)
        .items_center()
        .on_press_tx(on_press)
        .child(
            text(label)
                .font(theme::body(10.5, 500.0))
                .color(palette.ink_primary)
                .single_line(),
        )
}
