//! Lazy secondary Settings & on-demand `procwatch` Memory Dashboard window (`720×500 pt`).
//!
//! GPU & memory invariants:
//! - Instantiated lazily on first open via `rune::open_window` with `.keep_running()` and
//!   `.release_gpu_when_closed()` so startup GPU cost is strictly `0 MB` and closing Settings
//!   immediately destroys its `NSWindow`, `CAMetalLayer`, `IOSurface`, and Metal device.
//! - Zero offscreen `Rgba16Float` layers: strictly avoids `.blur()`, `.clip_rounded()`,
//!   `.clip_corners()`, and `Transition::opacity()`, rendering every surface, specular hairline,
//!   toggle thumb, and proportional bar inside Rune's single instanced Metal uber pass.
//! - Zero background timers: the Memory & Performance sample runs on open, on Refresh, and on
//!   the Trim & Park follow-up only. No periodic `Tx::wake_at` keeps the window repainting.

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
    Align, Color, Cursor, Cx, Drag, El, Icon, Key, KeyEvent, Phase, Shadow, SpringPair, TextStyle,
    Transition, Tx, col, el, hairline, row, spacer, text,
};

use crate::{icons, theme};

/// Fixed Preferences window dimensions in logical points.
pub const SETTINGS_WINDOW_SIZE: (f32, f32) = (720.0, 500.0);

/// Rapid follow-up sample delay after clicking "Trim & Park Now".
pub const FORCE_DORMANT_FOLLOWUP_SECS: f64 = 0.30;

/// One-shot delay after the Memory tab becomes visible, so the readout settles past the
/// Settings window's first-paint compositor peak. Never rescheduled into a periodic loop.
pub const SETTLE_SAMPLE_SECS: f64 = 2.5;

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

const SIDEBAR_WIDTH: f32 = 186.0;
const HOVER_SLIDER_WIDTH: f32 = 136.0;
const COCKPIT_BAR_WIDTH: f32 = 454.0;
const SUBSYSTEM_BAR_WIDTH: f32 = 216.0;

type ActionSink = Arc<dyn Fn(SettingsAction) + Send + Sync>;
type TelemetrySampler = Arc<dyn Fn(NotchPhase, u64) -> MemoryTelemetry + Send + Sync>;
type CloseHandler = Arc<dyn Fn() + Send + Sync>;

fn health_color(health: BudgetHealth) -> Color {
    match health {
        BudgetHealth::Healthy => theme::status_sage(),
        BudgetHealth::NearLimit => theme::status_sand(),
        BudgetHealth::OverBudget => theme::status_clay(),
    }
}

fn phase_dot_color(phase: NotchPhase) -> Color {
    match phase {
        NotchPhase::DeepDormant => theme::status_sage(),
        NotchPhase::WarmDormant => theme::ink_secondary(),
        NotchPhase::CompactPill | NotchPhase::ExpandedNotch => theme::accent_slate(),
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
        self.model.set_visible(false);
        self.model.select_tab(tab);
        self.model
            .sync_from_notch(config, displays, calendar_auth, phase);
        self.model.update_telemetry(telemetry);
    }

    /// Opens Settings visibly onto `tab`: one immediate sample plus one one-shot settle sample
    /// when the Memory tab is showing.
    pub fn open_on_tab(&mut self, tab: SettingsTab, tx: &mut Tx) {
        self.model.set_visible(true);
        self.model.select_tab(tab);
        self.sample_if_visible(tx);
    }

    /// Switches tabs interactively from the sidebar.
    pub fn select_tab(&mut self, tab: SettingsTab, tx: &mut Tx) {
        if self.model.select_tab(tab) {
            self.sample_if_visible(tx);
        }
    }

    /// Handles window visibility transitions (`App::on_visibility`).
    pub fn handle_visibility(&mut self, visible: bool, tx: &mut Tx) {
        if visible {
            self.unaccounted_baseline = None;
        }
        self.model.set_visible(visible);
        if visible {
            self.sample_if_visible(tx);
        } else {
            self.cancel_telemetry_timers();
            tx.settle();
        }
    }

    /// Handles window close (`App::on_close`), immediately cancelling all live telemetry timers.
    pub fn handle_close(&mut self, tx: &mut Tx) {
        self.model.set_visible(false);
        self.cancel_telemetry_timers();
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
    fn sample_if_visible(&mut self, tx: &mut Tx) {
        self.cancel_telemetry_timers();
        if self.model.should_poll_telemetry() {
            let _ = self.sample_now();
            let settle_due = tx.clock() + SETTLE_SAMPLE_SECS;
            self.settle_sample_due = Some(settle_due);
            tx.wake_at(settle_due);
        }
    }

    /// Samples the live telemetry on demand (Refresh); no background timer follows.
    pub fn refresh_telemetry(&mut self, _tx: &mut Tx) {
        if self.model.should_poll_telemetry() {
            let _ = self.sample_now();
        }
    }

    /// Triggers Force Deep Dormant + trims caches and schedules a rapid +300 ms follow-up sample
    /// so the live telemetry cockpit visibly reflects the drop right after parking Metal.
    pub fn trigger_force_deep_dormant(&mut self, tx: &mut Tx) {
        let action = self.model.force_deep_dormant();
        self.emit(Some(action));
        if self.model.should_poll_telemetry() {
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
            return self.sample_now();
        }
        match (self.settle_sample_due, self.rapid_sample_due) {
            (Some(settle), Some(rapid)) => tx.wake_at(settle.min(rapid)),
            (Some(due), None) | (None, Some(due)) => tx.wake_at(due),
            (None, None) => {}
        }
        false
    }

    /// Requests closing Settings: the app's close handler hides the window, which releases its
    /// `IOSurface` and GPU while keeping the Host/Runtime warm for an instant reopen.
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
    let active_tab = state.model.active_tab();
    let (title, subtitle) = tab_header(active_tab);
    let motion = state.motion_spec(cx.is_reduced_motion());

    let body = match active_tab {
        SettingsTab::General => general_tab(state, motion),
        SettingsTab::MediaAndCalendar => media_and_calendar_tab(state, motion),
        SettingsTab::MemoryAndPerformance => memory_and_performance_tab(state, motion),
    }
    .transition(settings_tab_transition(motion));

    // A single full-width drag header makes moving the borderless window discoverable. Its
    // only interactive control (close) is marked `.no_window_drag()` so it still presses.
    col()
        .key(KEY_SETTINGS_ROOT)
        .w_full()
        .h_full()
        .fill(theme::canvas_bg())
        .border_gradient(
            1.0,
            theme::border_specular_top(),
            theme::border_specular_bottom(),
        )
        .child(page_header(title, subtitle))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .child(sidebar(state, motion))
                .child(
                    col()
                        .key(KEY_SETTINGS_CONTENT)
                        .grow(1.0)
                        .shrink()
                        .h_full()
                        .px(24.0)
                        .pt(3.0)
                        .pb(3.0)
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
            "Event-driven music playback and strictly lazy EventKit schedule",
        ),
        SettingsTab::MemoryAndPerformance => (
            "Memory & Performance",
            "Apple Silicon footprint \u{00b7} includes this Settings window",
        ),
    }
}

fn settings_tab_transition(motion: MotionSpec) -> Transition {
    if motion.is_reduced() {
        return Transition::none();
    }
    Transition::offset(0.0, 4.0).springs(SpringPair::new(motion.settings_tab, motion.settings_tab))
}

fn sidebar(state: &SettingsWindowState, motion: MotionSpec) -> El {
    let active = state.model.active_tab();
    let phase = state.model.notch_phase();

    // Refined double-bezel brand emblem featuring Glance's official tilted-arc mark.
    let brand_emblem = el()
        .size(30.0, 30.0)
        .radius(8.5)
        .continuous_corners()
        .fill(theme::surface_card())
        .border_gradient(
            1.0,
            theme::border_specular_top(),
            theme::border_specular_bottom(),
        )
        .center()
        .child(
            el().size(24.0, 24.0)
                .radius(6.0)
                .continuous_corners()
                .fill(theme::surface_well())
                .center()
                .child(icons::icon(
                    &icons::GLANCE_MARK_ICON,
                    15.0,
                    theme::ink_primary(),
                )),
        );

    let brand = row()
        .w_full()
        .px(6.0)
        .items_center()
        .gap(10.0)
        .window_drag()
        .child(brand_emblem)
        .child(
            col()
                .gap(1.0)
                .child(
                    text("Glance")
                        .font(TextStyle::new(14.0, 600.0))
                        .color(theme::ink_primary())
                        .single_line(),
                )
                .child(
                    text("1.0.0")
                        .font(TextStyle::new(10.0, 500.0))
                        .color(theme::ink_tertiary())
                        .single_line(),
                ),
        );

    let nav = col()
        .w_full()
        .gap(3.0)
        .child(nav_item(
            KEY_SETTINGS_NAV_GENERAL,
            SettingsTab::General,
            "General",
            &icons::SLIDERS_ICON,
            active == SettingsTab::General,
            motion,
        ))
        .child(nav_item(
            KEY_SETTINGS_NAV_MEDIA,
            SettingsTab::MediaAndCalendar,
            "Media & Calendar",
            &icons::MUSIC_NOTE_ICON,
            active == SettingsTab::MediaAndCalendar,
            motion,
        ))
        .child(nav_item(
            KEY_SETTINGS_NAV_MEMORY,
            SettingsTab::MemoryAndPerformance,
            "Memory & Perf",
            &icons::ACTIVITY_ICON,
            active == SettingsTab::MemoryAndPerformance,
            motion,
        ));

    let footer = col()
        .w_full()
        .pt(12.0)
        .px(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme::hairline_subtle())
        .gap(3.0)
        .child(
            row()
                .items_center()
                .gap(6.5)
                .child(el().size(6.0, 6.0).radius(3.0).fill(phase_dot_color(phase)))
                .child(
                    text(phase_label(phase))
                        .font(TextStyle::new(10.5, 550.0))
                        .color(theme::ink_primary().alpha(0.88))
                        .single_line(),
                ),
        )
        .child(
            text("Native Metal")
                .font(TextStyle::new(9.5, 450.0))
                .color(theme::ink_tertiary())
                .single_line(),
        );

    col()
        .key(KEY_SETTINGS_SIDEBAR)
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(theme::sidebar_bg())
        .border_sides([0.0, 1.0, 0.0, 0.0], theme::hairline_subtle())
        .px(12.0)
        .py(18.0)
        .gap(14.0)
        .child(brand)
        .child(hairline(theme::hairline_subtle()))
        .child(nav)
        .child(spacer())
        .child(footer)
}

fn nav_item(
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
        .h(32.0)
        .px(10.0)
        .radius(8.0)
        .continuous_corners()
        .items_center()
        .gap(9.0)
        .hover(theme::ink_primary().alpha(if selected { 0.09 } else { 0.045 }))
        .press_scale(0.97)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut SettingsWindowState, tx| {
            s.select_tab(tab, tx);
        });

    if selected {
        btn = btn.child(
            el().key("settings-nav-active-pill")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(8.0)
                .continuous_corners()
                .fill(theme::surface_raised())
                .border_gradient(
                    1.0,
                    theme::border_specular_top(),
                    theme::border_specular_bottom(),
                )
                .matched("settings-nav-pill")
                .motion(motion.control),
        );
    }

    btn.child(
        icons::icon(
            glyph,
            13.0,
            if selected {
                theme::ink_primary()
            } else {
                theme::ink_tertiary()
            },
        )
        .paint_order(1),
    )
    .child(
        text(label)
            .font(TextStyle::new(12.0, if selected { 600.0 } else { 500.0 }))
            .color(if selected {
                theme::ink_primary()
            } else {
                theme::ink_secondary()
            })
            .paint_order(1)
            .single_line(),
    )
}

fn page_header(title: &'static str, subtitle: &'static str) -> El {
    let close_btn = el()
        .key(KEY_SETTINGS_CLOSE_BTN)
        .size(24.0, 24.0)
        .radius(12.0)
        .fill(theme::surface_card())
        .hover(theme::surface_raised())
        .border(1.0, theme::hairline_subtle())
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .no_window_drag()
        .center()
        .on_press_tx(|s: &mut SettingsWindowState, tx| {
            s.request_close(tx);
        })
        .child(icons::icon(
            &icons::CLOSE_ICON,
            10.5,
            theme::ink_secondary(),
        ));

    row()
        .key(KEY_SETTINGS_DRAG_HEADER)
        .w_full()
        .items_start()
        .justify_between()
        .px(24.0)
        .pt(8.0)
        .pb(8.0)
        .gap(12.0)
        .window_drag()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(
                    text(title)
                        .font(TextStyle::new(18.0, 600.0))
                        .color(theme::ink_primary())
                        .single_line(),
                )
                .child(
                    text(subtitle)
                        .font(TextStyle::new(11.0, 450.0))
                        .color(theme::ink_secondary())
                        .single_line(),
                ),
        )
        .child(close_btn)
}

fn section_card() -> El {
    col()
        .w_full()
        .px(14.0)
        .py(9.0)
        .radius(12.0)
        .continuous_corners()
        .fill(theme::surface_card())
        .border_gradient(
            1.0,
            theme::border_specular_top(),
            theme::border_specular_bottom(),
        )
        .gap(6.0)
}

fn section_kicker(label: &'static str) -> El {
    text(label)
        .font(TextStyle::new(9.0, 650.0))
        .color(theme::ink_tertiary())
        .single_line()
}

fn setting_row(title: &'static str, detail: &'static str, control: El) -> El {
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(1.0)
                .child(
                    text(title)
                        .font(TextStyle::new(12.0, 550.0))
                        .color(theme::ink_primary())
                        .single_line(),
                )
                .child(
                    text(detail)
                        .font(TextStyle::new(10.0, 450.0))
                        .color(theme::ink_tertiary())
                        .truncate(),
                ),
        )
        .child(control)
}

fn toggle_switch(
    key: &'static str,
    checked: bool,
    motion: MotionSpec,
    on_toggle: impl Fn(&mut SettingsWindowState, &mut Tx) + 'static,
) -> El {
    let track_fill = if checked {
        theme::accent_platinum()
    } else {
        theme::surface_well()
    };
    let track_border = if checked {
        theme::accent_platinum()
    } else {
        theme::ink_primary().alpha(0.14)
    };
    let knob_fill = if checked {
        theme::ink_inverse()
    } else {
        theme::ink_secondary()
    };
    let knob_x = if checked { 17.0 } else { 3.0 };

    el().key(key)
        .size(34.0, 20.0)
        .radius(10.0)
        .fill(track_fill)
        .border(1.0, track_border)
        .press_scale(0.95)
        .cursor(Cursor::Pointer)
        .on_press_tx(on_toggle)
        .child(
            el().key(format!("{key}-knob"))
                .absolute(knob_x, 3.0)
                .size(14.0, 14.0)
                .radius(7.0)
                .fill(knob_fill)
                .box_shadow(Shadow {
                    x: 0.0,
                    y: 1.0,
                    blur: 2.5,
                    spread: 0.0,
                    color: Color::BLACK.alpha(0.28),
                    inset: false,
                })
                .motion(motion.toggle),
        )
}

fn general_tab(state: &SettingsWindowState, motion: MotionSpec) -> El {
    let cfg = state.model.config();
    let displays = state.model.displays();
    let preferred_uuid = cfg.preferred_display_uuid.as_deref();

    // Full-width compact display selector rows so long macOS display names like
    // "Built-in Liquid Retina XDR" never truncate awkwardly.
    let mut display_rows = col().w_full().gap(3.5);
    let auto_selected = preferred_uuid.is_none();
    display_rows = display_rows.child(display_option_row(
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
            key,
            name,
            &dims,
            disp.safe_area_top > 0.0,
            selected,
            Some(disp.uuid.clone()),
        ));
    }

    let display_section = section_card()
        .py(7.0)
        .gap(5.5)
        .child(section_kicker("DISPLAY & VISIBILITY"))
        .child(display_rows)
        .child(hairline(theme::hairline_subtle()))
        .child(setting_row(
            "Auto-Switch Display",
            "Follow active monitor when preferred display disconnects",
            toggle_switch(
                KEY_SETTINGS_TOGGLE_AUTO_SWITCH,
                cfg.auto_switch_display,
                motion,
                |s, _tx| {
                    let next = !s.model.config().auto_switch_display;
                    let act = s.model.set_auto_switch_display(next);
                    s.emit(act);
                },
            ),
        ))
        .child(hairline(theme::hairline_subtle()))
        .child(setting_row(
            "Full-Screen Auto-Hide",
            "Hide compact pill when apps enter full screen",
            fullscreen_segmented_control(cfg.fullscreen_auto_hide, motion),
        ));

    // Timing & Dormancy card
    let hover_ms = cfg.hover_delay_ms;
    let hover_frac = (hover_ms as f32 / HOVER_DELAY_MS_MAX as f32).clamp(0.0, 1.0);
    let fill_w = hover_frac * HOVER_SLIDER_WIDTH;
    let thumb_x = (fill_w - 5.5).clamp(0.0, HOVER_SLIDER_WIDTH - 11.0);

    let hover_control = row()
        .items_center()
        .gap(6.0)
        .child(step_nudge_button(KEY_SETTINGS_HOVER_DEC, "−", move |s| {
            let cur = s.model.config().hover_delay_ms;
            let next = cur.saturating_sub(HOVER_DELAY_STEP_MS);
            let act = s.model.set_hover_delay_ms(next);
            s.emit(act);
        }))
        .child(
            el().key(KEY_SETTINGS_HOVER_SLIDER)
                .w(HOVER_SLIDER_WIDTH)
                .h(18.0)
                .cursor(Cursor::Pointer)
                .on_drag(|s: &mut SettingsWindowState, drag: &mut Drag, _tx| {
                    s.handle_hover_slider_drag(drag);
                })
                .child(
                    el().absolute(0.0, 7.0)
                        .w(HOVER_SLIDER_WIDTH)
                        .h(4.0)
                        .radius(2.0)
                        .fill(theme::surface_well())
                        .border(0.75, theme::hairline_subtle()),
                )
                .child(
                    el().absolute(0.0, 7.0)
                        .w(fill_w.max(0.0))
                        .h(4.0)
                        .radius(2.0)
                        .fill(theme::accent_platinum()),
                )
                .child(
                    el().absolute(thumb_x, 3.5)
                        .size(11.0, 11.0)
                        .radius(5.5)
                        .fill(theme::ink_primary())
                        .box_shadow(Shadow {
                            x: 0.0,
                            y: 1.0,
                            blur: 3.5,
                            spread: 0.0,
                            color: Color::BLACK.alpha(0.45),
                            inset: false,
                        }),
                ),
        )
        .child(step_nudge_button(KEY_SETTINGS_HOVER_INC, "+", move |s| {
            let cur = s.model.config().hover_delay_ms;
            let next = (cur + HOVER_DELAY_STEP_MS).min(HOVER_DELAY_MS_MAX);
            let act = s.model.set_hover_delay_ms(next);
            s.emit(act);
        }))
        .child(
            text(format!("{hover_ms} ms"))
                .font(TextStyle::new(10.5, 600.0))
                .color(theme::ink_primary())
                .w(42.0)
                .align(Align::End)
                .single_line(),
        );

    let timing_section = section_card()
        .py(7.0)
        .gap(5.5)
        .child(section_kicker("TIMING & DORMANCY"))
        .child(setting_row(
            "Hover Reveal Delay",
            "Delay before hover opens Glance",
            hover_control,
        ))
        .child(hairline(theme::hairline_subtle()))
        .child(setting_row(
            "Deep Dormant Timeout",
            "Release Metal GPU surface after quiet period",
            dormant_presets_control(cfg.deep_dormant_secs, motion),
        ))
        .child(hairline(theme::hairline_subtle()))
        .child(setting_row(
            "Animation Speed",
            if motion.is_reduced() {
                "Reduce Motion is on — animation speed is locked"
            } else {
                "Calm, Balanced or Snappy; tap the track to preview"
            },
            motion_speed_control(state, motion),
        ));

    // Privacy & System card
    let privacy_section = section_card()
        .py(7.0)
        .gap(5.5)
        .child(section_kicker("PRIVACY & SYSTEM"))
        .child(setting_row(
            "Exclude from Screen Capture",
            "Omit notch overlay from screenshots and recordings",
            toggle_switch(
                KEY_SETTINGS_TOGGLE_CAPTURE,
                cfg.exclude_from_capture,
                motion,
                |s, _tx| {
                    let next = !s.model.config().exclude_from_capture;
                    let act = s.model.set_exclude_from_capture(next);
                    s.emit(act);
                },
            ),
        ))
        .child(hairline(theme::hairline_subtle()))
        .child(setting_row(
            "Show Menu Bar Icon",
            "Keep Glance template icon in the macOS menu bar",
            toggle_switch(
                KEY_SETTINGS_TOGGLE_MENUBAR,
                cfg.show_menu_bar_icon,
                motion,
                |s, _tx| {
                    let next = !s.model.config().show_menu_bar_icon;
                    let act = s.model.set_show_menu_bar_icon(next);
                    s.emit(act);
                },
            ),
        ));

    col()
        .key("settings-tab-general")
        .w_full()
        .grow(1.0)
        .gap(2.0)
        .child(display_section)
        .child(timing_section)
        .child(privacy_section)
}

fn display_option_row(
    key: impl Into<String>,
    title: &str,
    meta: &str,
    has_notch: bool,
    selected: bool,
    target_uuid: Option<String>,
) -> El {
    let radio = if selected {
        el().size(12.0, 12.0)
            .radius(6.0)
            .fill(theme::accent_platinum())
            .center()
            .child(el().size(4.5, 4.5).radius(2.25).fill(theme::ink_inverse()))
    } else {
        el().size(12.0, 12.0)
            .radius(6.0)
            .border(1.15, theme::ink_tertiary().alpha(0.75))
    };

    let mut r = row()
        .key(key)
        .w_full()
        .h(25.0)
        .px(9.0)
        .radius(7.5)
        .continuous_corners()
        .fill(if selected {
            theme::surface_raised()
        } else {
            theme::surface_well().alpha(0.55)
        })
        .hover(if selected {
            theme::surface_raised()
        } else {
            theme::ink_primary().alpha(0.05)
        })
        .border(
            1.0,
            if selected {
                theme::ink_primary().alpha(0.28)
            } else {
                theme::hairline_subtle()
            },
        )
        .press_scale(0.98)
        .cursor(Cursor::Pointer)
        .items_center()
        .gap(7.5)
        .on_press_tx(move |s: &mut SettingsWindowState, _tx| {
            let act = s.model.select_display(target_uuid.clone());
            s.emit(act);
        })
        .child(radio)
        .child(icons::icon(
            &icons::DISPLAY_ICON,
            11.5,
            if selected {
                theme::ink_primary()
            } else {
                theme::ink_tertiary()
            },
        ))
        .child(
            text(title)
                .font(TextStyle::new(11.0, if selected { 600.0 } else { 500.0 }))
                .color(if selected {
                    theme::ink_primary()
                } else {
                    theme::ink_secondary()
                })
                .single_line(),
        )
        .child(spacer());

    if has_notch {
        r = r.child(
            el().px(5.0)
                .py(1.0)
                .radius(4.0)
                .fill(theme::ink_primary().alpha(0.08))
                .child(
                    text("Notch")
                        .font(TextStyle::new(8.5, 600.0))
                        .color(theme::ink_secondary())
                        .single_line(),
                ),
        );
    }

    r.child(
        text(meta)
            .font(TextStyle::new(9.5, 450.0))
            .color(if selected {
                theme::ink_secondary()
            } else {
                theme::ink_tertiary()
            })
            .single_line(),
    )
}

fn fullscreen_segmented_control(current: FullscreenAutoHide, motion: MotionSpec) -> El {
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

    let mut seg = row().p_seg_track().gap(2.0);

    for (key, policy, label) in opts {
        let active = current == policy;
        let mut item = el()
            .key(key)
            .px(8.5)
            .py(3.5)
            .radius(6.0)
            .press_scale(0.96)
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut SettingsWindowState, _tx| {
                let act = s.model.set_fullscreen_auto_hide(policy);
                s.emit(act);
            });
        if active {
            item = item.child(
                el().key("settings-fs-active-pill")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(6.0)
                    .fill(theme::surface_raised())
                    .border_gradient(
                        1.0,
                        theme::border_specular_top(),
                        theme::border_specular_bottom(),
                    )
                    .matched("settings-fs-pill")
                    .motion(motion.control),
            );
        }
        item = item.child(
            text(label)
                .font(TextStyle::new(10.0, if active { 600.0 } else { 500.0 }))
                .color(if active {
                    theme::ink_primary()
                } else {
                    theme::ink_secondary()
                })
                .paint_order(1)
                .single_line(),
        );
        seg = seg.child(item);
    }

    seg
}

fn dormant_presets_control(current_secs: u64, motion: MotionSpec) -> El {
    let keys = [
        KEY_SETTINGS_DORMANT_15,
        KEY_SETTINGS_DORMANT_30,
        KEY_SETTINGS_DORMANT_60,
        KEY_SETTINGS_DORMANT_120,
        KEY_SETTINGS_DORMANT_300,
    ];
    let labels = ["15s", "30s", "60s", "2m", "5m"];

    let mut seg = row().p_seg_track().gap(2.0);
    for ((&secs, key), label) in DEEP_DORMANT_PRESETS_SECS.iter().zip(keys).zip(labels) {
        let active = current_secs == secs;
        let mut item = el()
            .key(key)
            .px(8.0)
            .py(3.5)
            .radius(6.0)
            .press_scale(0.96)
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut SettingsWindowState, _tx| {
                let act = s.model.set_deep_dormant_secs(secs);
                s.emit(act);
            });
        if active {
            item = item.child(
                el().key("settings-dormant-active-pill")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(6.0)
                    .fill(theme::surface_raised())
                    .border_gradient(
                        1.0,
                        theme::border_specular_top(),
                        theme::border_specular_bottom(),
                    )
                    .matched("settings-dormant-pill")
                    .motion(motion.control),
            );
        }
        item = item.child(
            text(label)
                .font(TextStyle::new(10.0, if active { 600.0 } else { 500.0 }))
                .color(if active {
                    theme::ink_primary()
                } else {
                    theme::ink_secondary()
                })
                .paint_order(1)
                .single_line(),
        );
        seg = seg.child(item);
    }
    seg
}

fn motion_speed_control(state: &SettingsWindowState, motion: MotionSpec) -> El {
    let current = state.model.config().motion_speed;
    let reduced = motion.is_reduced();
    let active_tier = current.tier();
    let mut seg = row().p_seg_track().gap(2.0);

    for tier in MotionSpeedTier::ALL {
        let key = match tier {
            MotionSpeedTier::Calm => KEY_SETTINGS_MOTION_CALM,
            MotionSpeedTier::Balanced => KEY_SETTINGS_MOTION_BALANCED,
            MotionSpeedTier::Snappy => KEY_SETTINGS_MOTION_SNAPPY,
        };
        let active = active_tier == tier;
        let mut item = el().key(key).px(8.5).py(3.5).radius(6.0);
        if reduced {
            item = item.cursor(Cursor::Default);
        } else {
            item = item.press_scale(0.96).cursor(Cursor::Pointer).on_press_tx(
                move |s: &mut SettingsWindowState, _tx| {
                    let act = s.model.set_motion_speed_tier(tier);
                    s.emit(act);
                },
            );
        }
        if active {
            item = item.child(
                el().key("settings-motion-active-pill")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(6.0)
                    .fill(theme::surface_raised())
                    .border_gradient(
                        1.0,
                        theme::border_specular_top(),
                        theme::border_specular_bottom(),
                    )
                    .matched("settings-motion-pill")
                    .motion(motion.control),
            );
        }
        item = item.child(
            text(tier.label())
                .font(TextStyle::new(10.0, if active { 600.0 } else { 500.0 }))
                .color(if reduced {
                    theme::ink_tertiary()
                } else if active {
                    theme::ink_primary()
                } else {
                    theme::ink_secondary()
                })
                .paint_order(1)
                .single_line(),
        );
        seg = seg.child(item);
    }

    let mut control = row().items_center().gap(6.0).child(seg).child(
        text(format!("{:.1}×", current.get()))
            .key(KEY_SETTINGS_MOTION_SPEED_VALUE)
            .font(TextStyle::new(10.5, 600.0))
            .color(if reduced {
                theme::ink_tertiary()
            } else {
                theme::ink_primary()
            })
            .w(30.0)
            .align(Align::End)
            .single_line(),
    );
    if reduced {
        control = control.child(
            text("Reduce Motion")
                .key(KEY_SETTINGS_MOTION_REDUCE_NOTE)
                .font(TextStyle::new(9.0, 550.0))
                .color(theme::status_sand())
                .single_line(),
        );
    } else {
        control = control.child(motion_preview_control(state, motion));
    }
    control
}

fn motion_preview_control(state: &SettingsWindowState, motion: MotionSpec) -> El {
    let mut track = row()
        .key(KEY_SETTINGS_MOTION_PREVIEW)
        .size(50.0, 20.0)
        .padding(3.0)
        .radius(10.0)
        .fill(theme::surface_well())
        .hover(theme::ink_primary().alpha(0.08))
        .border(1.0, theme::hairline_subtle())
        .items_center()
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut SettingsWindowState, _tx| {
            s.toggle_motion_preview();
        });

    let knob = el()
        .key(KEY_SETTINGS_MOTION_PREVIEW_KNOB)
        .size(14.0, 14.0)
        .radius(7.0)
        .fill(if state.motion_preview_on {
            theme::accent_platinum()
        } else {
            theme::ink_secondary()
        })
        .motion(motion.control);

    if state.motion_preview_on {
        track = track.child(spacer()).child(knob);
    } else {
        track = track.child(knob).child(spacer());
    }
    track
}

fn step_nudge_button(
    key: &'static str,
    symbol: &'static str,
    on_press: impl Fn(&mut SettingsWindowState) + 'static,
) -> El {
    el().key(key)
        .size(20.0, 20.0)
        .radius(5.5)
        .fill(theme::surface_raised())
        .hover(theme::ink_primary().alpha(0.14))
        .border(1.0, theme::border_subtle())
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .center()
        .on_press(on_press)
        .child(
            text(symbol)
                .font(TextStyle::new(11.5, 600.0))
                .color(theme::ink_primary())
                .single_line(),
        )
}

fn media_and_calendar_tab(state: &SettingsWindowState, motion: MotionSpec) -> El {
    let cfg = state.model.config();
    let auth = state.model.calendar_auth();
    let helper = state.model.media_helper();
    let (helper_text, helper_dot) = match helper.status {
        glance_core::media_adapter::MediaHelperStatus::Disabled => (
            "Disabled · zero helper cost".to_string(),
            theme::ink_tertiary(),
        ),
        glance_core::media_adapter::MediaHelperStatus::Idle => (
            "Idle · helper stopped, zero processes".to_string(),
            theme::status_sage(),
        ),
        glance_core::media_adapter::MediaHelperStatus::Starting => {
            ("Starting helper…".to_string(), theme::status_sand())
        }
        glance_core::media_adapter::MediaHelperStatus::Probing => {
            ("Probing now playing…".to_string(), theme::status_sand())
        }
        glance_core::media_adapter::MediaHelperStatus::Active => (
            helper
                .memory_bytes
                .map(|bytes| format!("Active · {} helper", format_compact_bytes(bytes)))
                .unwrap_or_else(|| "Active · measuring memory…".to_string()),
            theme::status_sage(),
        ),
        glance_core::media_adapter::MediaHelperStatus::Unavailable => (
            format!(
                "Unavailable · {}",
                helper.detail.as_deref().unwrap_or("adapter failed")
            ),
            theme::status_clay(),
        ),
    };

    let media_panel = section_card()
        .py(11.0)
        .gap(9.0)
        .child(section_kicker("MEDIA SOURCES"))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(10.0)
                .child(
                    row()
                        .items_center()
                        .gap(10.0)
                        .child(
                            el().size(28.0, 28.0)
                                .radius(7.5)
                                .continuous_corners()
                                .fill(theme::surface_raised())
                                .border(1.0, theme::border_subtle())
                                .center()
                                .child(icons::icon(
                                    &icons::MUSIC_NOTE_ICON,
                                    13.5,
                                    theme::ink_primary(),
                                )),
                        )
                        .child(
                            col()
                                .gap(1.5)
                                .child(
                                    text("Apple Music & Spotify")
                                        .font(TextStyle::new(12.5, 600.0))
                                        .color(theme::ink_primary())
                                        .single_line(),
                                )
                                .child(
                                    text("Distributed notifications · Bounded 126 KB artwork")
                                        .font(TextStyle::new(10.0, 450.0))
                                        .color(theme::ink_tertiary())
                                        .single_line(),
                                ),
                        ),
                )
                .child(
                    row()
                        .items_center()
                        .gap(5.5)
                        .child(el().size(5.5, 5.5).radius(2.75).fill(theme::status_sage()))
                        .child(
                            text("Active · Zero subprocesses")
                                .font(TextStyle::new(10.0, 500.0))
                                .color(theme::ink_secondary())
                                .single_line(),
                        ),
                ),
        )
        .child(hairline(theme::hairline_subtle()))
        .child(setting_row(
            "Browser & System Media",
            "Lazy browser/player Now Playing through the bundled BSD-3 adapter",
            toggle_switch(
                KEY_SETTINGS_TOGGLE_MEDIAREMOTE,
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
                .gap(5.5)
                .child(el().size(5.5, 5.5).radius(2.75).fill(helper_dot))
                .child(
                    text(helper_text)
                        .font(TextStyle::new(9.5, 500.0))
                        .color(theme::ink_secondary())
                        .truncate(),
                ),
        )
        .child(
            text(
                "Runs only while browser/system audio plays; stops after an idle grace. Measured helper memory is shown above.",
            )
            .font(TextStyle::new(9.5, 450.0))
            .color(theme::ink_tertiary())
            .truncate(),
        );

    let (auth_label, auth_dot) = match auth {
        CalendarAuthStatus::Disabled => ("Disabled", theme::ink_tertiary()),
        CalendarAuthStatus::NotDetermined => ("Not Determined", theme::status_sand()),
        CalendarAuthStatus::Authorized => ("Authorized", theme::status_sage()),
        CalendarAuthStatus::Denied => ("Denied", theme::status_clay()),
    };

    let auth_cta = match auth {
        CalendarAuthStatus::NotDetermined => el()
            .key(KEY_SETTINGS_CALENDAR_REQUEST_BTN)
            .px(11.0)
            .py(5.0)
            .radius(7.0)
            .fill(theme::accent_platinum())
            .hover(theme::ink_primary())
            .press_scale(0.96)
            .cursor(Cursor::Pointer)
            .on_press_tx(|s: &mut SettingsWindowState, _tx| {
                let act = s.model.request_calendar_access();
                if act.is_some() {
                    // `RequestCalendarAccess` only drives the EventKit prompt; persist the
                    // now-enabled calendar preference so it survives a restart.
                    let cfg = s.model.config().clone();
                    s.emit(Some(SettingsAction::ConfigChanged(Box::new(cfg))));
                }
                s.emit(act);
            })
            .child(
                text("Request Access")
                    .font(TextStyle::new(10.5, 600.0))
                    .color(theme::ink_inverse())
                    .single_line(),
            ),
        CalendarAuthStatus::Denied => el()
            .key(KEY_SETTINGS_CALENDAR_PRIVACY_BTN)
            .px(11.0)
            .py(5.0)
            .radius(7.0)
            .fill(theme::surface_raised())
            .hover(theme::ink_primary().alpha(0.14))
            .border(1.0, theme::border_subtle())
            .press_scale(0.96)
            .cursor(Cursor::Pointer)
            .on_press_tx(|_s: &mut SettingsWindowState, tx| {
                if tx.open_url(PRIVACY_CALENDARS_URL).is_err() {
                    // Headless runtimes may not expose a URL opener.
                }
            })
            .child(
                text("Open Privacy Settings")
                    .font(TextStyle::new(10.5, 600.0))
                    .color(theme::ink_primary())
                    .single_line(),
            ),
        CalendarAuthStatus::Authorized => row()
            .items_center()
            .gap(4.5)
            .child(icons::icon(&icons::CHECK_ICON, 11.0, theme::status_sage()))
            .child(
                text("Connected")
                    .font(TextStyle::new(10.5, 550.0))
                    .color(theme::status_sage())
                    .single_line(),
            ),
        CalendarAuthStatus::Disabled => text("EventKit unloaded · 0 MB")
            .font(TextStyle::new(10.0, 500.0))
            .color(theme::ink_tertiary())
            .single_line(),
    };

    let calendar_panel = section_card()
        .py(11.0)
        .gap(9.0)
        .child(section_kicker("CALENDAR & REMINDERS"))
        .child(setting_row(
            "Today's Schedule & Reminders",
            "Show upcoming events and inline reminders in the expanded notch",
            toggle_switch(
                KEY_SETTINGS_TOGGLE_CALENDAR,
                cfg.calendar_enabled,
                motion,
                |s, _tx| {
                    let next = !s.model.config().calendar_enabled;
                    let act = s.model.set_calendar_enabled(next);
                    s.emit(act);
                },
            ),
        ))
        .child(hairline(theme::hairline_subtle()))
        .child(
            row()
                .w_full()
                .px(11.0)
                .py(8.5)
                .radius(8.5)
                .fill(theme::surface_well())
                .border(1.0, theme::hairline_subtle())
                .items_center()
                .justify_between()
                .child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(
                            text("EventKit")
                                .font(TextStyle::new(10.5, 500.0))
                                .color(theme::ink_secondary())
                                .single_line(),
                        )
                        .child(
                            row()
                                .key(KEY_SETTINGS_CALENDAR_AUTH_BADGE)
                                .px(7.0)
                                .py(2.0)
                                .radius(5.0)
                                .fill(theme::surface_card())
                                .border(1.0, theme::border_subtle())
                                .items_center()
                                .gap(5.0)
                                .child(el().size(5.5, 5.5).radius(2.75).fill(auth_dot))
                                .child(
                                    text(auth_label)
                                        .font(TextStyle::new(10.0, 550.0))
                                        .color(theme::ink_primary().alpha(0.90))
                                        .single_line(),
                                ),
                        ),
                )
                .child(auth_cta),
        )
        .child(
            text(
                "While off, EKEventStore stays unloaded with zero background calendar connections.",
            )
            .font(TextStyle::new(9.5, 450.0))
            .color(theme::ink_tertiary())
            .truncate(),
        );

    col()
        .key("settings-tab-media-calendar")
        .w_full()
        .grow(1.0)
        .gap(12.0)
        .child(media_panel)
        .child(calendar_panel)
}

fn memory_and_performance_tab(state: &SettingsWindowState, _motion: MotionSpec) -> El {
    let t = state.model.telemetry();
    let health = t.budget_health();
    let health_tint = health_color(health);
    let ratio = t.ceiling_ratio().clamp(0.0, 1.0) as f32;

    // 1. Unified Telemetry Cockpit Panel (1 architectural container with hairline dividers).
    let bar_fill_w = (COCKPIT_BAR_WIDTH * ratio).clamp(
        if t.footprint_bytes > 0 { 4.0 } else { 0.0 },
        COCKPIT_BAR_WIDTH,
    );

    let cockpit_upper = col()
        .w_full()
        .px(16.0)
        .pt(13.0)
        .pb(12.0)
        .gap(9.0)
        .child(
            row()
                .w_full()
                .items_end()
                .justify_between()
                .child(
                    col()
                        .gap(1.5)
                        .child(section_kicker(CURRENT_FOOTPRINT_LABEL))
                        .child(
                            text(format_mb(t.footprint_bytes))
                                .key(KEY_SETTINGS_MEMORY_FOOTPRINT)
                                .font(TextStyle::new(28.0, 650.0))
                                .color(theme::ink_primary())
                                .single_line(),
                        )
                        .child(
                            text("Settles after 2.5 s \u{00b7} Refresh to re-sample")
                                .font(TextStyle::new(9.0, 450.0))
                                .color(theme::ink_tertiary())
                                .single_line(),
                        ),
                )
                .child(
                    col()
                        .items_end()
                        .gap(4.0)
                        .child(
                            row()
                                .key(KEY_SETTINGS_MEMORY_PHASE_BADGE)
                                .px(8.0)
                                .py(3.0)
                                .radius(6.0)
                                .fill(theme::surface_well())
                                .border(1.0, theme::border_subtle())
                                .items_center()
                                .gap(5.5)
                                .child(el().size(6.0, 6.0).radius(3.0).fill(health_tint))
                                .child(
                                    text(format!("Notch: {}", phase_label(t.phase)))
                                        .font(TextStyle::new(10.0, 550.0))
                                        .color(theme::ink_primary())
                                        .single_line(),
                                ),
                        )
                        .child(
                            text(format!("Ceiling \u{2264} {:.0} MB", t.active_ceiling_mb()))
                                .font(TextStyle::new(10.0, 450.0))
                                .color(theme::ink_tertiary())
                                .single_line(),
                        ),
                ),
        )
        .child(
            el().w(COCKPIT_BAR_WIDTH)
                .h(4.0)
                .radius(2.0)
                .fill(theme::surface_well())
                .child(el().w(bar_fill_w).h(4.0).radius(2.0).fill(health_tint)),
        );

    let stat_divider = || el().w(1.0).h(26.0).fill(theme::hairline_subtle());

    let cockpit_stats = row()
        .w_full()
        .px(8.0)
        .py(10.0)
        .items_center()
        .child(cockpit_stat_col(
            KEY_SETTINGS_STAT_PEAK,
            LIFETIME_PEAK_LABEL,
            format_mb(t.footprint_peak_bytes),
        ))
        .child(stat_divider())
        .child(cockpit_stat_col(
            KEY_SETTINGS_STAT_RESIDENT,
            "Resident",
            format_mb(t.resident_bytes),
        ))
        .child(stat_divider())
        .child(cockpit_stat_col(
            KEY_SETTINGS_STAT_CPU,
            "CPU",
            format!("{:.2}%", t.cpu_pct),
        ))
        .child(stat_divider())
        .child(cockpit_stat_col(
            KEY_SETTINGS_STAT_FDS,
            "Open FDs",
            t.open_fds.to_string(),
        ));

    let cockpit_panel = col()
        .w_full()
        .radius(12.0)
        .continuous_corners()
        .fill(theme::surface_card())
        .border_gradient(
            1.0,
            theme::border_specular_top(),
            theme::border_specular_bottom(),
        )
        .child(cockpit_upper)
        .child(hairline(theme::hairline_subtle()))
        .child(cockpit_stats);

    // 2. Subsystem Breakdown Panel (monochrome warm-platinum & muted-slate proportional bars).
    let total_ref = t.footprint_bytes.max(1) as f64;
    let unaccounted_bytes = t.unaccounted_non_neg_bytes();

    let breakdown_panel = col()
        .w_full()
        .px(16.0)
        .py(11.0)
        .radius(12.0)
        .continuous_corners()
        .fill(theme::surface_card())
        .border_gradient(
            1.0,
            theme::border_specular_top(),
            theme::border_specular_bottom(),
        )
        .gap(5.5)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .pb(2.0)
                .child(section_kicker("SUBSYSTEM BREAKDOWN"))
                .child(
                    text("On-demand sample \u{00b7} Refresh")
                        .font(TextStyle::new(9.5, 450.0))
                        .color(theme::ink_tertiary())
                        .single_line(),
                ),
        )
        .child(subsystem_bar_row(
            "Rust Heap",
            t.heap_live_bytes,
            (t.heap_live_bytes as f64 / total_ref) as f32,
            theme::accent_platinum().alpha(0.86),
        ))
        .child(hairline(theme::hairline_subtle()))
        .child(subsystem_bar_row(
            "Album Artwork",
            t.artwork_bytes,
            (t.artwork_bytes as f64 / V1MemoryCeilings::ARTWORK_MAX_BYTES as f64) as f32,
            theme::accent_slate().alpha(0.86),
        ))
        .child(hairline(theme::hairline_subtle()))
        .child(subsystem_bar_row(
            "Shelf Thumbnails",
            t.shelf_thumbnail_bytes,
            (t.shelf_thumbnail_bytes as f64 / V1MemoryCeilings::SHELF_THUMBNAILS_MAX_BYTES as f64)
                as f32,
            theme::accent_slate().alpha(0.68),
        ))
        .child(hairline(theme::hairline_subtle()))
        .child(subsystem_bar_row(
            "OS & Metal Runtime",
            unaccounted_bytes,
            (unaccounted_bytes as f64 / total_ref) as f32,
            theme::ink_secondary().alpha(0.55),
        ))
        .child(
            text(format!(
                "Unaccounted \u{0394} {:+} KB since open \u{00b7} growth is the leak signal",
                state.unaccounted_delta_bytes() / 1024
            ))
            .font(TextStyle::new(9.0, 450.0))
            .color(theme::ink_tertiary())
            .single_line(),
        );

    // 3. Quiet inline v1 budget ledger + warm-platinum primary CTA button.
    let ledger_sep = || {
        text("·")
            .font(TextStyle::new(10.0, 500.0))
            .color(theme::ink_tertiary().alpha(0.65))
            .single_line()
    };

    let budget_ledger = row()
        .w_full()
        .px(2.0)
        .items_center()
        .gap(7.0)
        .child(budget_ledger_item(
            format!("Deep \u{2264} {:.0}", V1MemoryCeilings::DEEP_DORMANT_MB),
            t.phase == NotchPhase::DeepDormant,
        ))
        .child(ledger_sep())
        .child(budget_ledger_item(
            format!("Warm \u{2264} {:.0}", V1MemoryCeilings::WARM_DORMANT_MB),
            t.phase == NotchPhase::WarmDormant,
        ))
        .child(ledger_sep())
        .child(budget_ledger_item(
            format!("Compact \u{2264} {:.0}", V1MemoryCeilings::COMPACT_MUSIC_MB),
            t.phase == NotchPhase::CompactPill,
        ))
        .child(ledger_sep())
        .child(budget_ledger_item(
            format!("Expanded \u{2264} {:.0} MB", V1MemoryCeilings::EXPANDED_MB),
            t.phase == NotchPhase::ExpandedNotch,
        ));

    let trim_btn = row()
        .key(KEY_SETTINGS_BTN_FORCE_DEEP_DORMANT)
        .pl(8.0)
        .pr(13.0)
        .py(6.0)
        .radius(8.5)
        .continuous_corners()
        .fill(theme::accent_platinum())
        .hover(theme::ink_primary())
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .items_center()
        .gap(7.5)
        .on_press_tx(|s: &mut SettingsWindowState, tx| {
            s.trigger_force_deep_dormant(tx);
        })
        .child(
            el().size(18.0, 18.0)
                .radius(9.0)
                .fill(theme::ink_inverse().alpha(0.10))
                .center()
                .child(icons::icon(&icons::PARK_ICON, 10.5, theme::ink_inverse())),
        )
        .child(
            text("Trim & Park Now")
                .font(TextStyle::new(11.0, 600.0))
                .color(theme::ink_inverse())
                .single_line(),
        );

    let refresh_btn = row()
        .key(KEY_SETTINGS_BTN_REFRESH)
        .px(10.0)
        .py(6.0)
        .radius(8.5)
        .continuous_corners()
        .fill(theme::surface_raised())
        .border(1.0, theme::border_subtle())
        .hover(theme::surface_card())
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .items_center()
        .on_press_tx(|s: &mut SettingsWindowState, tx| {
            s.refresh_telemetry(tx);
        })
        .child(
            text("Refresh")
                .font(TextStyle::new(10.5, 550.0))
                .color(theme::ink_primary())
                .single_line(),
        );

    let footer_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(3.0)
                .child(budget_ledger)
                .child(
                    text("Parks Metal surface and clears ephemeral caches")
                        .font(TextStyle::new(9.5, 450.0))
                        .color(theme::ink_tertiary())
                        .truncate(),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(refresh_btn)
                .child(trim_btn),
        );

    col()
        .key("settings-tab-memory")
        .w_full()
        .grow(1.0)
        .gap(11.0)
        .child(cockpit_panel)
        .child(breakdown_panel)
        .child(el().pt(4.0).w_full().child(footer_row))
}

fn cockpit_stat_col(key: &'static str, label: &'static str, value: String) -> El {
    col()
        .key(key)
        .grow(1.0)
        .shrink()
        .px(10.0)
        .gap(2.0)
        .child(
            text(label)
                .font(TextStyle::new(9.5, 500.0))
                .color(theme::ink_tertiary())
                .single_line(),
        )
        .child(
            text(value)
                .font(TextStyle::new(13.5, 600.0))
                .color(theme::ink_primary())
                .single_line(),
        )
}

fn subsystem_bar_row(label: &'static str, bytes: u64, fraction: f32, tint: Color) -> El {
    let clamped = fraction.clamp(0.0, 1.0);
    let fill_w = if bytes == 0 {
        0.0
    } else {
        (SUBSYSTEM_BAR_WIDTH * clamped).clamp(3.0, SUBSYSTEM_BAR_WIDTH)
    };

    row()
        .w_full()
        .h(20.0)
        .items_center()
        .gap(10.0)
        .child(
            text(label)
                .font(TextStyle::new(11.0, 500.0))
                .color(theme::ink_secondary())
                .w(140.0)
                .truncate(),
        )
        .child(
            el().w(SUBSYSTEM_BAR_WIDTH)
                .h(3.5)
                .radius(1.75)
                .fill(theme::surface_well())
                .child(el().w(fill_w).h(3.5).radius(1.75).fill(tint)),
        )
        .child(
            text(format_compact_bytes(bytes))
                .font(TextStyle::new(10.5, 600.0))
                .color(theme::ink_primary())
                .grow(1.0)
                .align(Align::End)
                .single_line(),
        )
}

fn budget_ledger_item(label: impl Into<String>, active: bool) -> El {
    text(label)
        .font(TextStyle::new(9.5, if active { 600.0 } else { 450.0 }))
        .color(if active {
            theme::ink_primary()
        } else {
            theme::ink_tertiary()
        })
        .single_line()
}

trait SegTrackExt {
    fn p_seg_track(self) -> Self;
}

impl SegTrackExt for El {
    fn p_seg_track(self) -> Self {
        self.padding(2.5)
            .radius(8.0)
            .fill(theme::surface_well())
            .border(1.0, theme::hairline_subtle())
            .items_center()
    }
}
