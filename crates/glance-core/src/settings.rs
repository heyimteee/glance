//! Pure, deterministic Settings window controller across General, Media & Calendar,
//! and Memory & Performance tabs.
//!
//! Enforces the zero-timer invariant: on-demand memory sampling is permitted ONLY while
//! `visible && active_tab == SettingsTab::MemoryAndPerformance`.

use crate::calendar::CalendarAuthStatus;
use crate::config::{AppConfig, CompactPillLayout, FullscreenAutoHide};
use crate::display::DisplayGeometry;
use crate::machine::{NotchPhase, SurfaceState};
use crate::media_adapter::{MediaHelperInfo, MediaHelperStatus};
use crate::motion::{MotionSpec, MotionSpeed, MotionSpeedTier};
use crate::platform::SettingsTab;
use crate::settings_registry::{self, SettingId, SettingValue};
use crate::telemetry::{
    BudgetHealth, MemoryTelemetry, V1MemoryCeilings, format_compact_bytes, format_mb, phase_label,
};

use std::sync::Arc;

pub use crate::settings_registry::{
    DEEP_DORMANT_PRESETS_SECS, DEEP_DORMANT_SECS_MAX, DEEP_DORMANT_SECS_MIN, HOVER_DELAY_MS_MAX,
    HOVER_DELAY_MS_MIN, HOVER_DELAY_STEP_MS,
};

/// How a user-initiated Settings open treats focus.
///
/// The shipped non-activating panel keeps the user's app frontmost and never restores or
/// activates another app on close. Background/gate opens (`#48` builds the gate) only show the
/// window and never activate; the legacy activating modes are debug/A-B experiments reached
/// only through `GLANCE_SETTINGS_ACTIVATION_DEBUG`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsOpenMode {
    /// User-initiated open: the panel may become key, but only when Glance is already active
    /// (see [`settings_may_take_keys`]). The shipped non-activating panel keeps the user's app
    /// frontmost; only the debug activation modes activate Glance, and closing never restores
    /// another app.
    Focused,
    /// Background/gate: `show()` only; no activation, key request, or focus capture.
    Background,
}

impl SettingsOpenMode {
    pub const fn from_background(background: bool) -> Self {
        if background {
            Self::Background
        } else {
            Self::Focused
        }
    }

    pub const fn should_focus(self) -> bool {
        matches!(self, Self::Focused)
    }
}

/// What would make the Settings panel key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsKeyTrigger {
    /// The panel is being ordered front.
    Open,
    /// The user clicked inside the panel.
    Click,
}

/// The one rule for whether the Settings panel may become the key window.
///
/// Settings is a non-activating `NSPanel`: AppKit can make it key while Glance stays inactive,
/// and the WindowServer then sends the user's keystrokes to a Settings window with no focused
/// field. The shipped contract (ADR 0003, #97) is that Settings never takes focus from the app
/// the user is using. Therefore:
///
/// - a background/gate open never takes the keyboard;
/// - a user open takes it on open only when Glance is already the active app;
/// - a click inside the panel is the user deliberately handing Settings the keyboard, so it may
///   key the panel even while Glance stays inactive.
pub const fn settings_may_take_keys(
    mode: SettingsOpenMode,
    trigger: SettingsKeyTrigger,
    glance_active: bool,
) -> bool {
    match mode {
        SettingsOpenMode::Background => false,
        SettingsOpenMode::Focused => match trigger {
            SettingsKeyTrigger::Open => glance_active,
            SettingsKeyTrigger::Click => true,
        },
    }
}

/// Where the click-to-keyboard handover of a non-key Settings panel currently is (#155).
///
/// `Waiting` is the shipped resting state: the panel is open but not key, and the next click
/// may start a handover. `ClickInFlight` means the click's page change is happening and no key
/// request may run yet. `HandoverDue` means the click has ended but its Core Animation
/// transaction has not committed. `Committed` means the transaction is committed and a
/// post-click display tick is still owed. `Presented` is the boundary where the click has
/// ended, the transaction has committed and a post-click tick has arrived: the one key
/// request. `Key` means the panel owns the keyboard and a new click is ordinary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsKeyPhase {
    Waiting,
    ClickInFlight,
    HandoverDue,
    Committed,
    Presented,
    Key,
}

impl SettingsKeyPhase {
    /// True while a click handover can still be completed or cancelled. Every phase from the
    /// click's start through the emitted key request is live; `Presented` is the window between
    /// the commit observer asking for the key and the next normal main-run-loop turn acting on
    /// it. A workspace activation drops all of them; `Waiting` and `Key` have no pending
    /// handover.
    pub const fn is_pending(self) -> bool {
        matches!(
            self,
            Self::ClickInFlight | Self::HandoverDue | Self::Committed | Self::Presented
        )
    }
}

/// The only side effect the pure handover machine can ask the adapter for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsKeyAction {
    None,
    /// The click and its frame are both done; re-check the rule and make the panel key once.
    RequestKey,
}

/// One owner of "page first, then keyboard".
///
/// The macOS adapter feeds it the click boundary, the Core Animation commit boundary and the
/// display tick. It never derives permission itself: the caller asks
/// [`settings_may_take_keys`] and passes the answer to [`Self::on_click_began`]. The three
/// conditions are orthogonal: `click_ended`, `transaction_committed` and `frame_ticked`. A
/// commit or a tick that settles before the other is remembered; whichever settles second
/// emits the one `RequestKey`, and only when the click has also ended. A tick alone therefore
/// never requests the key before the commit (the v135b race), and a tick that lands 44-52 us
/// before the commit is not thrown away (the wave-2 split into two dropped frames).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsKeyHandover {
    phase: SettingsKeyPhase,
    click_ended: bool,
    transaction_committed: bool,
    frame_ticked: bool,
}

impl Default for SettingsKeyHandover {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsKeyHandover {
    pub const fn new() -> Self {
        Self {
            phase: SettingsKeyPhase::Waiting,
            click_ended: false,
            transaction_committed: false,
            frame_ticked: false,
        }
    }

    pub const fn phase(&self) -> SettingsKeyPhase {
        self.phase
    }

    /// A left mouse-down on a non-key panel. Only a permitted click while `Waiting` starts a
    /// handover; a refused (background) click and a second click in the same gesture are ordinary
    /// clicks.
    pub fn on_click_began(&mut self, may_take_keys: bool) -> SettingsKeyAction {
        if may_take_keys && self.phase == SettingsKeyPhase::Waiting {
            self.phase = SettingsKeyPhase::ClickInFlight;
            self.click_ended = false;
            self.transaction_committed = false;
            self.frame_ticked = false;
        }
        SettingsKeyAction::None
    }

    /// The click's dispatch (including a control's tracking loop) has finished.
    ///
    /// If both other boundaries already settled, the handover is complete and the key is
    /// requested now; otherwise the phase remembers which boundary is still owed.
    pub fn on_click_ended(&mut self) -> SettingsKeyAction {
        if self.phase != SettingsKeyPhase::ClickInFlight || self.click_ended {
            return SettingsKeyAction::None;
        }
        self.click_ended = true;
        if self.transaction_committed && self.frame_ticked {
            self.phase = SettingsKeyPhase::Presented;
            return SettingsKeyAction::RequestKey;
        }
        self.phase = if self.transaction_committed {
            SettingsKeyPhase::Committed
        } else {
            SettingsKeyPhase::HandoverDue
        };
        SettingsKeyAction::None
    }

    /// The Core Animation transaction containing the click's page change has committed.
    ///
    /// A commit that arrives before the click ends is remembered. A commit after a remembered
    /// tick completes the handover and requests the key now: Core Animation has already
    /// flushed the page transaction, so the key transition cannot run ahead of it. Otherwise
    /// the commit waits for the next display tick.
    pub fn on_commit(&mut self) -> SettingsKeyAction {
        match self.phase {
            SettingsKeyPhase::ClickInFlight => {
                self.transaction_committed = true;
            }
            SettingsKeyPhase::HandoverDue => {
                self.transaction_committed = true;
                if self.frame_ticked {
                    self.phase = SettingsKeyPhase::Presented;
                    return SettingsKeyAction::RequestKey;
                }
                self.phase = SettingsKeyPhase::Committed;
            }
            SettingsKeyPhase::Committed
            | SettingsKeyPhase::Presented
            | SettingsKeyPhase::Waiting
            | SettingsKeyPhase::Key => {}
        }
        SettingsKeyAction::None
    }

    /// A display tick. A tick during the click or before the commit is remembered, never acted
    /// on; a tick after the commit completes the handover and requests the key exactly once.
    pub fn on_tick(&mut self) -> SettingsKeyAction {
        match self.phase {
            SettingsKeyPhase::ClickInFlight | SettingsKeyPhase::HandoverDue => {
                self.frame_ticked = true;
            }
            SettingsKeyPhase::Committed => {
                self.frame_ticked = true;
                self.phase = SettingsKeyPhase::Presented;
                return SettingsKeyAction::RequestKey;
            }
            SettingsKeyPhase::Waiting | SettingsKeyPhase::Presented | SettingsKeyPhase::Key => {}
        }
        SettingsKeyAction::None
    }

    /// The panel is key now (the handover succeeded, or it keyed on open / Preview re-key).
    pub fn on_keyed(&mut self) {
        self.phase = SettingsKeyPhase::Key;
        self.click_ended = false;
        self.transaction_committed = false;
        self.frame_ticked = false;
    }

    /// The panel lost key: the next click must earn the keyboard again.
    pub fn on_resigned(&mut self) {
        self.cancel();
    }

    /// A new open (or reopen) starts a fresh gate.
    pub fn reset_for_open(&mut self) {
        self.cancel();
    }

    /// A close, app switch or cancelled click drops any pending handover.
    pub fn cancel(&mut self) {
        self.phase = SettingsKeyPhase::Waiting;
        self.click_ended = false;
        self.transaction_committed = false;
        self.frame_ticked = false;
    }
}

/// The window level a Settings panel state asks for (#155).
///
/// A non-key panel is a normal window: it is ordered in front when it opens with
/// `orderFrontRegardless`, and the user clicking another window (same app or another) puts it
/// behind exactly like any normal window. Only a key panel floats. The harness calibration
/// keeps the panel above the user's call window at every state; the shipped default never
/// selects it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPanelLevel {
    Normal,
    Floating,
    FloatingAbove,
}

pub const fn settings_panel_level(key: bool, above_discord: bool) -> SettingsPanelLevel {
    if above_discord {
        SettingsPanelLevel::FloatingAbove
    } else if key {
        SettingsPanelLevel::Floating
    } else {
        SettingsPanelLevel::Normal
    }
}

/// Whether a WindowServer panel-level change is needed (#155).
///
/// `setLevel:` is a real round-trip even when the requested level is the one the panel already
/// has. The Settings panel is created at the normal level for a non-key open, so a state that
/// asks for normal is already there; a key state asks for floating and does the one real
/// transition. One comparison keeps a redundant WindowServer call out of the key path.
pub const fn settings_level_change_needed(current: isize, desired: isize) -> bool {
    current != desired
}

/// Actions emitted by [`SettingsModel`] back to the running notch host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    /// Updated full [`AppConfig`] to apply live on the notch and persist atomically to TOML.
    ConfigChanged(Box<AppConfig>),
    /// User clicked the Calendar permission prompt CTA inside Settings.
    RequestCalendarAccess,
    /// User clicked the one-click "Force Deep Dormant & Trim Caches" button.
    ForceDeepDormant,
    /// User pressed Preview: play the real notch expand/collapse once at this duration.
    PreviewNotch { duration_ms: u64 },
}

/// Fixed native Settings content size in logical points.
pub const SETTINGS_WINDOW_SIZE: (f64, f64) = (720.0, 500.0);

/// One-shot delay after the Memory tab becomes visible so the readout settles past the native
/// window's first-paint compositor peak. Never rescheduled into a periodic loop.
pub const SETTLE_SAMPLE_SECS: f64 = 2.5;

/// Rapid follow-up sample after clicking "Trim & Park Now".
pub const FORCE_DORMANT_FOLLOWUP_SECS: f64 = 0.30;

/// Visible Memory refresh cadence. Every displayed value change commits an AppKit window
/// transaction (~1 ms for one label, measured), so a fast live readout costs CPU before the
/// panel draws anything. The idle-CPU target (<= 0.1 %) is met at 5 s; switching to the pane or
/// pressing Refresh samples immediately, so the headline number is fresh whenever the user looks
/// at it.
pub const MEMORY_REFRESH_SECS: f64 = 5.0;

/// Neutral placeholder shown as `CURRENT FOOTPRINT` until the settle sample lands.
pub const MEASURING_FOOTPRINT_LABEL: &str = "Measuring…";

/// Explicit cockpit annotation when the Settings-open budget is exceeded.
pub const OVER_BUDGET_LABEL: &str = "Over 55 MB budget";

/// LEAP signal line. At 720 pt the full sentence truncates, so the narrow copy reports the same
/// delta in MB; the full sentence stays at 1100 pt.
pub fn unaccounted_delta_text(kb: i64, narrow: bool) -> String {
    if narrow {
        format!("Unaccounted {:+} MB since open", kb / 1024)
    } else {
        format!(
            "Unaccounted Δ {:+} KB since open · growth is the leak signal.",
            kb
        )
    }
}

/// Displayed application version; the release bump and this label move together.
pub const APP_VERSION_LABEL: &str = "1.3.5";

/// Callback type for the host bridge that applies [`SettingsAction`]s.
pub type SettingsActionSink = Arc<dyn Fn(SettingsAction) + Send + Sync>;
/// Callback type for one full memory sample (heap, gauges and thread walk).
pub type SettingsTelemetrySampler = Arc<dyn Fn(NotchPhase, u64) -> MemoryTelemetry + Send + Sync>;

/// Cheap footprint/CPU/fd sample used by the once-per-second visible Memory refresh.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SettingsLightUsage {
    pub footprint_bytes: u64,
    pub footprint_peak_bytes: u64,
    pub resident_bytes: u64,
    pub cpu_pct: f64,
    pub open_fds: u32,
}

/// Callback type for the cheap once-per-second refresh.
pub type SettingsLightSampler = Arc<dyn Fn() -> SettingsLightUsage + Send + Sync>;

/// Which sample the current timer deadline owes. The controller hands this to the background
/// telemetry queue; the session itself no longer samples on the main thread in the UI path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TelemetryPlan {
    Full,
    Light,
}

/// Semantic tone for a status chip; the view maps it onto its palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusTone {
    Neutral,
    Sage,
    Sand,
    Clay,
    Accent,
}

/// One display choice in the native popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayOption {
    pub label: String,
    pub uuid: Option<String>,
}

/// Calendar permission status and the single CTA that matches it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalendarCallToAction {
    RequestAccess,
    OpenPrivacySettings,
    ManageInSystemSettings,
    Hidden,
}

/// Everything the Media & Calendar pane renders for EventKit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarPresentation {
    pub status_label: &'static str,
    pub tone: StatusTone,
    pub note: &'static str,
    pub call_to_action: CalendarCallToAction,
    pub call_to_action_label: &'static str,
}

/// Everything the Media & Calendar pane renders for the lazy helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaHelperPresentation {
    pub status_label: String,
    pub tone: StatusTone,
    pub note: &'static str,
    /// Longer status for the chip tooltip (for example the measured helper RSS).
    pub detail: Option<String>,
}

/// One subsystem breakdown row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubsystemTone {
    Heap,
    Artwork,
    Shelf,
    Runtime,
    Gpu,
}

/// One subsystem meter row, already formatted for the view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubsystemRow {
    pub label: &'static str,
    pub value: String,
    pub fraction_milli: u16,
    pub tone: SubsystemTone,
    pub primary_value: bool,
}

/// One budget-ledger entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedgerItem {
    pub label: &'static str,
    pub active: bool,
}

/// Formatted Memory & Performance readout.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryPresentation {
    pub footprint_label: String,
    pub resident_rss_label: String,
    pub measuring: bool,
    pub settled_note: &'static str,
    pub ceiling_label: String,
    pub phase_label: String,
    pub health: BudgetHealth,
    pub ratio: f64,
    pub peak: String,
    pub peak_tooltip: String,
    pub settled: String,
    pub cpu: String,
    pub open_files: String,
    pub subsystems: [SubsystemRow; 5],
    pub ledger: [LedgerItem; 4],
    pub unaccounted_delta_kb: i64,
    pub refresh_note: &'static str,
}

/// Formatted general-pane display selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplaySelection {
    pub options: Vec<DisplayOption>,
    pub selected_index: usize,
}

/// Formatted animation-speed row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MotionPresentation {
    pub tier: MotionSpeedTier,
    pub speed_label: String,
    pub caption: &'static str,
    pub reduced: bool,
}

/// Pure domain state for Glance's lazy secondary Settings window.
#[derive(Clone, Debug)]
pub struct SettingsModel {
    active_tab: SettingsTab,
    visible: bool,
    config: AppConfig,
    displays: Vec<DisplayGeometry>,
    calendar_auth: CalendarAuthStatus,
    notch_phase: NotchPhase,
    notch_surface: SurfaceState,
    telemetry: MemoryTelemetry,
    media_helper: MediaHelperInfo,
    revision: u64,
}

impl Default for SettingsModel {
    fn default() -> Self {
        Self::new(AppConfig::default())
    }
}

impl SettingsModel {
    pub fn new(config: AppConfig) -> Self {
        let calendar_auth = if config.calendar_enabled {
            CalendarAuthStatus::NotDetermined
        } else {
            CalendarAuthStatus::Disabled
        };
        let media_helper = if config.universal_media_remote {
            MediaHelperInfo::idle()
        } else {
            MediaHelperInfo::disabled()
        };
        Self {
            active_tab: SettingsTab::General,
            visible: false,
            config,
            displays: Vec::new(),
            calendar_auth,
            notch_phase: NotchPhase::WarmDormant,
            notch_surface: SurfaceState::Live,
            telemetry: MemoryTelemetry::default(),
            media_helper,
            revision: 0,
        }
    }

    pub const fn active_tab(&self) -> SettingsTab {
        self.active_tab
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    pub const fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn displays(&self) -> &[DisplayGeometry] {
        &self.displays
    }

    pub const fn calendar_auth(&self) -> CalendarAuthStatus {
        self.calendar_auth
    }

    pub const fn notch_phase(&self) -> NotchPhase {
        self.notch_phase
    }

    /// Explicit GPU surface tier of the running notch shell.
    pub const fn surface_state(&self) -> SurfaceState {
        self.notch_surface
    }

    pub const fn telemetry(&self) -> &MemoryTelemetry {
        &self.telemetry
    }

    pub const fn media_helper(&self) -> &MediaHelperInfo {
        &self.media_helper
    }

    /// Synchronizes lazy Browser & System Media helper state pushed from the notch host.
    pub fn sync_media_helper(&mut self, info: MediaHelperInfo) -> bool {
        if self.media_helper == info {
            return false;
        }
        self.media_helper = info;
        self.bump_revision();
        true
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Strict zero-timer invariant: live memory polling runs ONLY when the Settings
    /// window is visibly open AND currently showing the Memory & Performance tab.
    pub const fn should_poll_telemetry(&self) -> bool {
        self.visible && matches!(self.active_tab, SettingsTab::MemoryAndPerformance)
    }

    pub fn select_tab(&mut self, tab: SettingsTab) -> bool {
        if self.active_tab == tab {
            return false;
        }
        self.active_tab = tab;
        self.bump_revision();
        true
    }

    pub fn set_visible(&mut self, visible: bool) -> bool {
        if self.visible == visible {
            return false;
        }
        self.visible = visible;
        self.bump_revision();
        true
    }

    /// Coerces and stores one setting through its registry descriptor.
    pub(crate) fn update_setting(
        &mut self,
        id: SettingId,
        value: SettingValue,
    ) -> Option<SettingsAction> {
        let descriptor = settings_registry::descriptor(id);
        let coerced = descriptor.coerce(value);
        if self.config.setting_value(id) == coerced {
            return None;
        }
        self.config.set_setting_value(id, coerced);
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn select_display(&mut self, uuid: Option<String>) -> Option<SettingsAction> {
        let normalized = uuid.filter(|s| !s.is_empty());
        self.update_setting(
            SettingId::PreferredDisplayUuid,
            SettingValue::OptionalText(normalized),
        )
    }

    pub fn set_auto_switch_display(&mut self, enabled: bool) -> Option<SettingsAction> {
        self.update_setting(SettingId::AutoSwitchDisplay, SettingValue::Bool(enabled))
    }

    pub fn set_fullscreen_auto_hide(
        &mut self,
        policy: FullscreenAutoHide,
    ) -> Option<SettingsAction> {
        self.update_setting(
            SettingId::FullscreenAutoHide,
            SettingValue::FullscreenAutoHide(policy),
        )
    }

    /// Selects how the closed notch presents live music (`Full`, `Minimal`, or `None`).
    pub fn set_compact_pill_layout(&mut self, layout: CompactPillLayout) -> Option<SettingsAction> {
        self.update_setting(
            SettingId::CompactPillLayout,
            SettingValue::CompactPillLayout(layout),
        )
    }

    pub fn set_hover_delay_ms(&mut self, ms: u64) -> Option<SettingsAction> {
        self.update_setting(SettingId::HoverDelayMs, SettingValue::Unsigned(ms))
    }

    /// Sets the shared animation-speed multiplier, clamped to `0.5×`–`2.0×`.
    pub fn set_motion_speed(&mut self, speed: f32) -> Option<SettingsAction> {
        let speed = MotionSpeed::new(speed);
        self.update_setting(SettingId::MotionSpeed, SettingValue::MotionSpeed(speed))
    }

    /// Selects one of the Calm / Balanced / Snappy detents.
    pub fn set_motion_speed_tier(&mut self, tier: MotionSpeedTier) -> Option<SettingsAction> {
        self.set_motion_speed(tier.speed())
    }

    /// The shared motion language for this preference after Reduce Motion is applied.
    pub fn motion_spec(&self, reduced_motion: bool) -> MotionSpec {
        self.config.motion_spec_for(reduced_motion)
    }

    pub fn set_deep_dormant_secs(&mut self, secs: u64) -> Option<SettingsAction> {
        self.update_setting(SettingId::DeepDormantSecs, SettingValue::Unsigned(secs))
    }

    pub fn set_exclude_from_capture(&mut self, excluded: bool) -> Option<SettingsAction> {
        self.update_setting(SettingId::ExcludeFromCapture, SettingValue::Bool(excluded))
    }

    pub fn set_show_menu_bar_icon(&mut self, visible: bool) -> Option<SettingsAction> {
        self.update_setting(SettingId::ShowMenuBarIcon, SettingValue::Bool(visible))
    }

    pub fn set_universal_media_remote(&mut self, enabled: bool) -> Option<SettingsAction> {
        let action =
            self.update_setting(SettingId::UniversalMediaRemote, SettingValue::Bool(enabled));
        if action.is_some() {
            self.media_helper = if enabled {
                MediaHelperInfo::idle()
            } else {
                MediaHelperInfo::disabled()
            };
        }
        action
    }

    pub fn set_calendar_enabled(&mut self, enabled: bool) -> Option<SettingsAction> {
        let action = self.update_setting(SettingId::CalendarEnabled, SettingValue::Bool(enabled));
        if action.is_some() {
            self.calendar_auth = if enabled {
                CalendarAuthStatus::NotDetermined
            } else {
                CalendarAuthStatus::Disabled
            };
        }
        action
    }

    pub fn request_calendar_access(&mut self) -> Option<SettingsAction> {
        if matches!(
            self.calendar_auth,
            CalendarAuthStatus::Authorized | CalendarAuthStatus::Denied
        ) {
            return None;
        }
        self.config
            .set_setting_value(SettingId::CalendarEnabled, SettingValue::Bool(true));
        self.calendar_auth = CalendarAuthStatus::NotDetermined;
        self.bump_revision();
        Some(SettingsAction::RequestCalendarAccess)
    }

    pub fn force_deep_dormant(&mut self) -> SettingsAction {
        self.bump_revision();
        SettingsAction::ForceDeepDormant
    }

    /// Synchronizes live state pushed from the running notch overlay into Settings.
    ///
    /// Compatibility entry point for hosts that only forward [`NotchPhase`]; it derives the
    /// closest surface tier from the phase. Callers that have the explicit
    /// [`SurfaceState`] must pass it through [`Self::sync_from_notch_with_surface`] so the
    /// budget ledger and phase label reflect a released or prewarmed surface exactly.
    pub fn sync_from_notch(
        &mut self,
        config: AppConfig,
        displays: Vec<DisplayGeometry>,
        calendar_auth: CalendarAuthStatus,
        phase: NotchPhase,
    ) -> bool {
        let surface = match phase {
            NotchPhase::DeepDormant => SurfaceState::Released,
            NotchPhase::WarmDormant | NotchPhase::CompactPill | NotchPhase::ExpandedNotch => {
                SurfaceState::Live
            }
        };
        self.sync_from_notch_with_surface(config, displays, calendar_auth, phase, surface)
    }

    /// Synchronizes live notch state including the explicit [`SurfaceState`] tier.
    pub fn sync_from_notch_with_surface(
        &mut self,
        config: AppConfig,
        displays: Vec<DisplayGeometry>,
        calendar_auth: CalendarAuthStatus,
        phase: NotchPhase,
        surface: SurfaceState,
    ) -> bool {
        let changed = self.config != config
            || self.displays != displays
            || self.calendar_auth != calendar_auth
            || self.notch_phase != phase
            || self.notch_surface != surface;
        if !changed {
            return false;
        }
        self.config = config;
        self.displays = displays;
        self.calendar_auth = calendar_auth;
        self.notch_phase = phase;
        self.notch_surface = surface;
        self.telemetry.phase = phase;
        self.bump_revision();
        true
    }

    /// Updates only the explicit surface tier when the notch phase did not change.
    pub fn sync_surface_state(&mut self, surface: SurfaceState) -> bool {
        if self.notch_surface == surface {
            return false;
        }
        self.notch_surface = surface;
        self.bump_revision();
        true
    }

    pub fn update_telemetry(&mut self, mut telemetry: MemoryTelemetry) -> bool {
        // The live phase is authoritative and arrives through `sync_from_notch`. A sample
        // captured during a Preview can land after the real notch has already collapsed; it
        // must not roll the phase (and the Settings status label) back to Expanded.
        telemetry.phase = self.notch_phase;
        if self.telemetry == telemetry {
            return false;
        }
        self.telemetry = telemetry;
        self.bump_revision();
        true
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

/// Stable sidebar order for the three Settings panes.
pub const fn tab_index(tab: SettingsTab) -> usize {
    match tab {
        SettingsTab::General => 0,
        SettingsTab::MediaAndCalendar => 1,
        SettingsTab::MemoryAndPerformance => 2,
    }
}

/// Maps a sidebar row back to its pane.
pub const fn tab_from_index(index: usize) -> Option<SettingsTab> {
    match index {
        0 => Some(SettingsTab::General),
        1 => Some(SettingsTab::MediaAndCalendar),
        2 => Some(SettingsTab::MemoryAndPerformance),
        _ => None,
    }
}

/// Pane title and subtitle, matching the audited native prototype.
pub const fn tab_header(tab: SettingsTab) -> (&'static str, &'static str) {
    match tab {
        SettingsTab::General => (
            "General",
            "Display targeting, reveal timing, and privacy defaults",
        ),
        SettingsTab::MediaAndCalendar => (
            "Media & Calendar",
            "Event-driven playback and an on-demand calendar",
        ),
        SettingsTab::MemoryAndPerformance => (
            "Memory & Performance",
            "Live Apple Silicon footprint and subsystem telemetry",
        ),
    }
}

/// Display popup rows: `Primary (Auto)` first, then every connected display in host order.
pub fn display_selection(model: &SettingsModel) -> DisplaySelection {
    let mut options = vec![DisplayOption {
        label: String::from("Primary (Auto)"),
        uuid: None,
    }];
    let mut selected_index = 0;
    for display in model.displays() {
        let label = display
            .name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map_or_else(|| String::from("Display"), str::to_owned);
        if model
            .config()
            .preferred_display_uuid
            .as_deref()
            .is_some_and(|uuid| uuid.eq_ignore_ascii_case(&display.uuid))
        {
            selected_index = options.len();
        }
        options.push(DisplayOption {
            label,
            uuid: Some(display.uuid.clone()),
        });
    }
    if selected_index >= options.len() {
        selected_index = 0;
    }
    DisplaySelection {
        options,
        selected_index,
    }
}

/// EventKit status chip, explanatory note and the CTA that keeps the existing flow.
pub const fn calendar_presentation(auth: CalendarAuthStatus) -> CalendarPresentation {
    match auth {
        CalendarAuthStatus::Disabled => CalendarPresentation {
            status_label: "Unloaded",
            tone: StatusTone::Neutral,
            note: "EventKit stays unloaded while this is off.",
            call_to_action: CalendarCallToAction::Hidden,
            call_to_action_label: "",
        },
        CalendarAuthStatus::NotDetermined => CalendarPresentation {
            status_label: "Not Determined",
            tone: StatusTone::Sand,
            note: "macOS asks only when you request access.",
            call_to_action: CalendarCallToAction::RequestAccess,
            call_to_action_label: "Request Access",
        },
        CalendarAuthStatus::Authorized => CalendarPresentation {
            status_label: "Authorized",
            tone: StatusTone::Sage,
            note: "Reads the local calendar only; no network.",
            call_to_action: CalendarCallToAction::ManageInSystemSettings,
            call_to_action_label: "Manage in System Settings…",
        },
        CalendarAuthStatus::Denied => CalendarPresentation {
            status_label: "Denied",
            tone: StatusTone::Clay,
            note: "Enable Calendar access in System Settings to restore it.",
            call_to_action: CalendarCallToAction::OpenPrivacySettings,
            call_to_action_label: "Open Privacy Settings",
        },
    }
}

/// Browser & System Media helper chip and explanatory note.
pub fn media_helper_presentation(helper: &MediaHelperInfo) -> MediaHelperPresentation {
    match helper.status {
        MediaHelperStatus::Disabled => MediaHelperPresentation {
            status_label: String::from("Off"),
            tone: StatusTone::Neutral,
            note: "No helper process starts until a media source plays.",
            detail: None,
        },
        MediaHelperStatus::Idle => MediaHelperPresentation {
            status_label: String::from("Stopped"),
            tone: StatusTone::Sage,
            note: "Starts when browser or system audio plays.",
            detail: None,
        },
        MediaHelperStatus::Starting => MediaHelperPresentation {
            status_label: String::from("Starting…"),
            tone: StatusTone::Sand,
            note: "Waiting for the first now-playing snapshot.",
            detail: None,
        },
        MediaHelperStatus::Probing => MediaHelperPresentation {
            status_label: String::from("Probing…"),
            tone: StatusTone::Sand,
            note: "Looking for the active track after the notch opened.",
            detail: None,
        },
        MediaHelperStatus::Active => MediaHelperPresentation {
            status_label: String::from("Active"),
            tone: StatusTone::Sage,
            note: "Stops after an idle grace when playback ends.",
            detail: Some(helper.memory_bytes.map_or_else(
                || String::from("Active · measuring helper"),
                |bytes| format!("Active · {} helper", format_compact_bytes(bytes)),
            )),
        },
        MediaHelperStatus::Unavailable => MediaHelperPresentation {
            status_label: String::from("Unavailable"),
            tone: StatusTone::Clay,
            note: "Glance retries when audio starts again.",
            detail: helper
                .detail
                .as_ref()
                .map(|detail| format!("Unavailable · {detail}")),
        },
    }
}

/// Budget ledger labels in notch-phase order.
pub const BUDGET_LEDGER_LABELS: [&str; 4] = [
    "Deep ≤ 18 MB",
    "Warm ≤ 22 MB",
    "Compact ≤ 30 MB",
    "Expanded ≤ 46 MB",
];

fn fraction_milli(numerator: u64, denominator: u64) -> u16 {
    if denominator == 0 {
        return 0;
    }
    let milli = (u128::from(numerator) * 1000) / u128::from(denominator);
    u16::try_from(milli.min(1000)).unwrap_or(1000)
}

fn subsystem_row(
    label: &'static str,
    bytes: u64,
    denominator: u64,
    tone: SubsystemTone,
) -> SubsystemRow {
    SubsystemRow {
        label,
        value: format_mb(bytes),
        fraction_milli: fraction_milli(bytes, denominator),
        tone,
        primary_value: matches!(tone, SubsystemTone::Gpu),
    }
}

/// Formats the live Memory & Performance pane. While measuring, the first-paint value is never
/// presented as the current footprint.
pub fn memory_presentation(session: &SettingsSession) -> MemoryPresentation {
    let telemetry = session.model.telemetry();
    let measuring = session.is_measuring();
    let total = telemetry.footprint_bytes.max(1);
    let gpu = telemetry.gpu_driver_bytes.min(telemetry.footprint_bytes);
    let os_runtime = telemetry.os_runtime_non_neg_bytes();
    let health = telemetry.budget_health_for_ceiling(V1MemoryCeilings::SETTINGS_BUDGET_MB);
    let phase = telemetry.phase;
    let surface = session.model.surface_state();
    // The explicit GPU surface tier selects the budget ledger first: a released surface sits in
    // the Deep budget, a prewarmed hidden surface in Warm, and only a live surface follows the
    // interaction phase (Compact / Expanded / Warm). 03-F4.
    let active_ledger = match surface {
        SurfaceState::Released => 0,
        SurfaceState::Prewarmed => 1,
        SurfaceState::Live => match phase {
            NotchPhase::DeepDormant => 0,
            NotchPhase::WarmDormant => 1,
            NotchPhase::CompactPill => 2,
            NotchPhase::ExpandedNotch => 3,
        },
    };
    let ledger = [
        LedgerItem {
            label: BUDGET_LEDGER_LABELS[0],
            active: active_ledger == 0,
        },
        LedgerItem {
            label: BUDGET_LEDGER_LABELS[1],
            active: active_ledger == 1,
        },
        LedgerItem {
            label: BUDGET_LEDGER_LABELS[2],
            active: active_ledger == 2,
        },
        LedgerItem {
            label: BUDGET_LEDGER_LABELS[3],
            active: active_ledger == 3,
        },
    ];
    MemoryPresentation {
        footprint_label: session.displayed_current_mb().map_or_else(
            || String::from(MEASURING_FOOTPRINT_LABEL),
            |mb| format!("{mb:.1} MB"),
        ),
        resident_rss_label: format_mb(telemetry.resident_bytes),
        measuring,
        settled_note: if measuring {
            "First-paint peak excluded · settles in 2.5 s"
        } else {
            "Settled after 2.5 s · Refresh re-samples"
        },
        ceiling_label: format!("Budget ≤ {:.0} MB", V1MemoryCeilings::SETTINGS_BUDGET_MB),
        phase_label: match surface {
            SurfaceState::Live => format!("Notch: {}", phase_label(phase)),
            SurfaceState::Released => format!("Notch: {} · GPU released", phase_label(phase)),
            SurfaceState::Prewarmed => format!("Notch: {} · surface prewarmed", phase_label(phase)),
        },
        health,
        ratio: if measuring {
            0.0
        } else {
            // The meter is drawn at ~one pixel per 0.3 %; a sub-0.1 % change is invisible and
            // must not redraw it (the Memory refresh compares this presentation).
            let ratio = telemetry
                .ceiling_ratio_for(V1MemoryCeilings::SETTINGS_BUDGET_MB)
                .clamp(0.0, 1.0);
            (ratio * 1000.0).round() / 1000.0
        },
        peak: format_mb(session.session_peak_bytes().max(telemetry.footprint_bytes)),
        peak_tooltip: format!(
            "Session peak since this Settings window opened: {} · lifetime high-water since launch: {} — includes one-time launch graphics",
            format_mb(session.session_peak_bytes().max(telemetry.footprint_bytes)),
            format_mb(telemetry.footprint_peak_bytes)
        ),
        settled: session
            .settled_footprint_bytes()
            .map_or_else(|| String::from("—"), format_mb),
        cpu: format!("{:.2}%", telemetry.cpu_pct),
        open_files: telemetry.open_fds.to_string(),
        subsystems: [
            subsystem_row(
                "Rust Heap",
                telemetry.heap_live_bytes,
                total,
                SubsystemTone::Heap,
            ),
            subsystem_row(
                "Album Artwork",
                telemetry.artwork_bytes,
                total,
                SubsystemTone::Artwork,
            ),
            subsystem_row(
                "Shelf Thumbnails",
                telemetry.shelf_thumbnail_bytes,
                total,
                SubsystemTone::Shelf,
            ),
            subsystem_row(
                "OS & Metal Runtime",
                os_runtime,
                total,
                SubsystemTone::Runtime,
            ),
            subsystem_row("GPU Driver Pool", gpu, total, SubsystemTone::Gpu),
        ],
        ledger,
        unaccounted_delta_kb: session.unaccounted_delta_bytes() / 1024,
        refresh_note: if measuring {
            "Sampling on demand"
        } else {
            // The controller used to flip this to "Sampled just now" after every sample, and
            // the next presentation flipped it back: two text changes per tick. One stable
            // string is both correct and the difference between a 1 Hz redraw and none.
            "Sampled just now"
        },
    }
}

/// Formats the live Memory & Performance pane from the model alone (no session timers).
///
/// Used by the declarative view builder; session-backed windows keep [`memory_presentation`]
/// because it also folds in the 2.5 s settle sample and session peak.
pub fn memory_presentation_for_model(model: &SettingsModel) -> MemoryPresentation {
    let telemetry = model.telemetry();
    let total = telemetry.footprint_bytes.max(1);
    let gpu = telemetry.gpu_driver_bytes.min(telemetry.footprint_bytes);
    let os_runtime = telemetry.os_runtime_non_neg_bytes();
    let health = telemetry.budget_health_for_ceiling(V1MemoryCeilings::SETTINGS_BUDGET_MB);
    let phase = model.notch_phase();
    let surface = model.surface_state();
    let active_ledger = match surface {
        SurfaceState::Released => 0,
        SurfaceState::Prewarmed => 1,
        SurfaceState::Live => match phase {
            NotchPhase::DeepDormant => 0,
            NotchPhase::WarmDormant => 1,
            NotchPhase::CompactPill => 2,
            NotchPhase::ExpandedNotch => 3,
        },
    };
    let ledger = [
        LedgerItem {
            label: BUDGET_LEDGER_LABELS[0],
            active: active_ledger == 0,
        },
        LedgerItem {
            label: BUDGET_LEDGER_LABELS[1],
            active: active_ledger == 1,
        },
        LedgerItem {
            label: BUDGET_LEDGER_LABELS[2],
            active: active_ledger == 2,
        },
        LedgerItem {
            label: BUDGET_LEDGER_LABELS[3],
            active: active_ledger == 3,
        },
    ];
    let ratio = (telemetry
        .ceiling_ratio_for(V1MemoryCeilings::SETTINGS_BUDGET_MB)
        .clamp(0.0, 1.0)
        * 1000.0)
        .round()
        / 1000.0;
    MemoryPresentation {
        footprint_label: format_mb(telemetry.footprint_bytes),
        resident_rss_label: format_mb(telemetry.resident_bytes),
        measuring: false,
        settled_note: "Live sample from the surface · values update without a view rebuild",
        ceiling_label: format!("Budget ≤ {:.0} MB", V1MemoryCeilings::SETTINGS_BUDGET_MB),
        phase_label: match surface {
            SurfaceState::Live => format!("Notch: {}", phase_label(phase)),
            SurfaceState::Released => format!("Notch: {} · GPU released", phase_label(phase)),
            SurfaceState::Prewarmed => {
                format!("Notch: {} · surface prewarmed", phase_label(phase))
            }
        },
        health,
        ratio,
        peak: format_mb(telemetry.footprint_peak_bytes),
        peak_tooltip: format!(
            "Lifetime high-water since launch: {} — includes one-time launch graphics",
            format_mb(telemetry.footprint_peak_bytes)
        ),
        settled: format_mb(telemetry.footprint_bytes),
        cpu: format!("{:.2}%", telemetry.cpu_pct),
        open_files: telemetry.open_fds.to_string(),
        subsystems: [
            subsystem_row(
                "Rust Heap",
                telemetry.heap_live_bytes,
                total,
                SubsystemTone::Heap,
            ),
            subsystem_row(
                "Album Artwork",
                telemetry.artwork_bytes,
                total,
                SubsystemTone::Artwork,
            ),
            subsystem_row(
                "Shelf Thumbnails",
                telemetry.shelf_thumbnail_bytes,
                total,
                SubsystemTone::Shelf,
            ),
            subsystem_row(
                "OS & Metal Runtime",
                os_runtime,
                total,
                SubsystemTone::Runtime,
            ),
            subsystem_row("GPU Driver Pool", gpu, total, SubsystemTone::Gpu),
        ],
        ledger,
        unaccounted_delta_kb: telemetry.unaccounted_non_neg_bytes() as i64 / 1024,
        refresh_note: "Sampled just now",
    }
}

/// Formats the animation-speed row.
pub fn motion_presentation(model: &SettingsModel, reduced: bool) -> MotionPresentation {
    let speed = model.config().motion_speed;
    MotionPresentation {
        tier: speed.tier(),
        speed_label: format!("{:.1}×", speed.get()),
        caption: if reduced {
            "Reduce Motion is on"
        } else {
            settings_registry::descriptor(SettingId::MotionSpeed).detail
        },
        reduced,
    }
}

/// Fraction of the Preview animation that has elapsed, in `[0, 1]`.
///
/// A missing, zero or non-finite duration is idle (`0.0`), never complete: a state reader must
/// not mistake "no animation" for "the animation has reached its expanded pose".
pub fn preview_progress(elapsed_secs: f64, duration_secs: f64) -> f64 {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 0.0;
    }
    if !elapsed_secs.is_finite() || elapsed_secs < 0.0 {
        return 0.0;
    }
    (elapsed_secs / duration_secs).clamp(0.0, 1.0)
}

/// Native Settings controller state: the pure model plus the only three one-shot timers the
/// window may own. No thread, no implicit poll loop, and every timer is cancelled when the
/// window closes or leaves the Memory pane.
#[derive(Clone)]
pub struct SettingsSession {
    model: SettingsModel,
    action_sink: Option<SettingsActionSink>,
    telemetry_sampler: Option<SettingsTelemetrySampler>,
    light_sampler: Option<SettingsLightSampler>,
    sample_seq: u64,
    settle_sample_due: Option<f64>,
    rapid_sample_due: Option<f64>,
    auto_sample_due: Option<f64>,
    measuring_footprint: bool,
    unaccounted_baseline: Option<i64>,
    session_peak_bytes: u64,
    settled_footprint_bytes: Option<u64>,
}

impl Default for SettingsSession {
    fn default() -> Self {
        Self::new(AppConfig::default())
    }
}

impl SettingsSession {
    pub fn new(config: AppConfig) -> Self {
        Self {
            model: SettingsModel::new(config),
            action_sink: None,
            telemetry_sampler: None,
            light_sampler: None,
            sample_seq: 0,
            settle_sample_due: None,
            rapid_sample_due: None,
            auto_sample_due: None,
            measuring_footprint: false,
            unaccounted_baseline: None,
            session_peak_bytes: 0,
            settled_footprint_bytes: None,
        }
    }

    pub fn with_action_sink(mut self, sink: SettingsActionSink) -> Self {
        self.action_sink = Some(sink);
        self
    }

    pub fn with_telemetry_sampler(mut self, sampler: SettingsTelemetrySampler) -> Self {
        self.telemetry_sampler = Some(sampler);
        self
    }

    pub fn with_light_sampler(mut self, sampler: SettingsLightSampler) -> Self {
        self.light_sampler = Some(sampler);
        self
    }

    pub fn set_action_sink(&mut self, sink: SettingsActionSink) {
        self.action_sink = Some(sink);
    }

    pub fn set_telemetry_sampler(&mut self, sampler: SettingsTelemetrySampler) {
        self.telemetry_sampler = Some(sampler);
    }

    pub fn set_light_sampler(&mut self, sampler: SettingsLightSampler) {
        self.light_sampler = Some(sampler);
    }

    pub const fn model(&self) -> &SettingsModel {
        &self.model
    }

    pub fn model_mut(&mut self) -> &mut SettingsModel {
        &mut self.model
    }

    pub fn motion_spec(&self, reduced_motion: bool) -> MotionSpec {
        self.model.motion_spec(reduced_motion)
    }

    /// Duration of the one-shot Preview animation: the shared notch enter + exit springs at
    /// the currently selected speed, or the short Reduce Motion feedback token.
    pub fn preview_motion_duration(&self, reduced: bool) -> f64 {
        if reduced {
            return f64::from(crate::motion::REDUCED_MOTION_FEEDBACK_SECS);
        }
        let spec = self.motion_spec(false);
        f64::from(spec.notch_enter.duration + spec.notch_exit.duration)
    }

    /// Emits the real-notch preview action; the host expands and collapses once.
    pub fn preview_notch(&mut self) {
        let duration_ms = (self.preview_motion_duration(false) * 1000.0).round() as u64;
        self.emit(Some(SettingsAction::PreviewNotch { duration_ms }));
    }

    pub const fn has_pending_telemetry_timer(&self) -> bool {
        self.settle_sample_due.is_some() || self.rapid_sample_due.is_some()
    }

    /// The next deadline any Settings-owned timer must service.
    pub fn next_deadline(&self) -> Option<f64> {
        match (
            self.settle_sample_due,
            self.rapid_sample_due,
            self.auto_sample_due,
        ) {
            (Some(a), Some(b), Some(c)) => Some(a.min(b).min(c)),
            (Some(a), Some(b), None) | (Some(a), None, Some(b)) | (None, Some(a), Some(b)) => {
                Some(a.min(b))
            }
            (Some(due), None, None) | (None, Some(due), None) | (None, None, Some(due)) => {
                Some(due)
            }
            (None, None, None) => None,
        }
    }

    pub const fn is_measuring(&self) -> bool {
        self.measuring_footprint
    }

    pub fn displayed_current_mb(&self) -> Option<f64> {
        if self.measuring_footprint {
            None
        } else {
            Some(self.model.telemetry().footprint_mb())
        }
    }

    pub const fn memory_budget_ceiling_mb(&self) -> f64 {
        V1MemoryCeilings::SETTINGS_BUDGET_MB
    }

    pub fn memory_budget_ratio(&self) -> f64 {
        self.model
            .telemetry()
            .ceiling_ratio_for(self.memory_budget_ceiling_mb())
    }

    pub fn memory_budget_health(&self) -> BudgetHealth {
        self.model
            .telemetry()
            .budget_health_for_ceiling(self.memory_budget_ceiling_mb())
    }

    pub fn unaccounted_delta_bytes(&self) -> i64 {
        let current = self.model.telemetry().unaccounted_bytes.unwrap_or(0);
        current - self.unaccounted_baseline.unwrap_or(current)
    }

    /// Highest `phys_footprint` sampled by this Settings session (open sample + ticks/refresh).
    pub const fn session_peak_bytes(&self) -> u64 {
        self.session_peak_bytes
    }

    /// `phys_footprint` at the 2.5 s settle sample for the current Memory visit.
    pub const fn settled_footprint_bytes(&self) -> Option<u64> {
        self.settled_footprint_bytes
    }

    fn emit(&self, action: Option<SettingsAction>) {
        if let Some(action) = action
            && let Some(sink) = &self.action_sink
        {
            sink(action);
        }
    }

    fn sample_now(&mut self) -> bool {
        let Some(sampler) = &self.telemetry_sampler else {
            return false;
        };
        self.sample_seq = self.sample_seq.wrapping_add(1);
        let sample = sampler(self.model.notch_phase(), self.sample_seq);
        if self.unaccounted_baseline.is_none()
            && !self.measuring_footprint
            && sample.unaccounted_bytes.is_some()
        {
            // Baseline at the first settled sample. The first-paint allocations are not a leak
            // and would otherwise show as a ~20 MB "growth" on a fresh window.
            self.unaccounted_baseline = sample.unaccounted_bytes;
        }
        let changed = self.model.update_telemetry(sample);
        self.session_peak_bytes = self
            .session_peak_bytes
            .max(self.model.telemetry().footprint_bytes);
        changed
    }

    /// Cheap 1 Hz refresh: keeps the last full sample's heap/gauges/unaccounted breakdown and
    /// updates only the fields the native sampler can read without walking threads or heaps.
    fn sample_light(&mut self) -> bool {
        let Some(sampler) = &self.light_sampler else {
            return self.sample_now();
        };
        let usage = sampler();
        self.sample_seq = self.sample_seq.wrapping_add(1);
        let mut sample = self.model.telemetry().clone();
        sample.footprint_bytes = usage.footprint_bytes;
        sample.footprint_peak_bytes = sample.footprint_peak_bytes.max(usage.footprint_peak_bytes);
        sample.resident_bytes = usage.resident_bytes;
        sample.cpu_pct = usage.cpu_pct;
        sample.open_fds = usage.open_fds;
        sample.phase = self.model.notch_phase();
        sample.sample_seq = self.sample_seq;
        let changed = self.model.update_telemetry(sample);
        self.session_peak_bytes = self
            .session_peak_bytes
            .max(self.model.telemetry().footprint_bytes);
        changed
    }

    fn cancel_telemetry_timers(&mut self) {
        self.settle_sample_due = None;
        self.rapid_sample_due = None;
        self.auto_sample_due = None;
    }

    /// Keeps the process-global allocation-counting gate (#120) exactly aligned with
    /// [`SettingsModel::should_poll_telemetry`]: counting runs only while Settings is
    /// visible on the Memory & Performance tab, and stops the moment it is not.
    fn sync_alloc_counting(&self) {
        crate::alloc_gate::set_alloc_counting_enabled(self.model.should_poll_telemetry());
    }

    /// Schedules one immediate sample, one settle sample and the visible-pane refresh cadence.
    fn sample_if_visible(&mut self, now: f64, hold_current_display: bool) {
        self.cancel_telemetry_timers();
        if self.model.should_poll_telemetry() {
            self.measuring_footprint = hold_current_display;
            let _ = self.sample_now();
            self.settle_sample_due = Some(now + SETTLE_SAMPLE_SECS);
        } else {
            self.measuring_footprint = false;
        }
    }

    /// Opens visibly onto `tab`.
    pub fn open_on_tab(&mut self, tab: SettingsTab, now: f64) {
        self.model.set_visible(true);
        self.model.select_tab(tab);
        self.unaccounted_baseline = None;
        self.session_peak_bytes = 0;
        self.settled_footprint_bytes = None;
        self.sync_alloc_counting();
        self.sample_if_visible(now, true);
    }

    /// Pane switch where the Memory pane already carries a fresh pre-displayed sample: no entry
    /// sample on the switch turn, the full settle sample and the normal heartbeat still run.
    pub fn select_tab_presampled(&mut self, tab: SettingsTab, now: f64) -> bool {
        if !self.model.select_tab(tab) {
            self.sync_alloc_counting();
            return false;
        }
        self.sync_alloc_counting();
        if matches!(tab, SettingsTab::MemoryAndPerformance) {
            self.settled_footprint_bytes = None;
            // A fresh counting session re-seeds its heap baseline at the first full
            // sample, so the unaccounted delta rebaselines there instead of jumping by
            // the re-attribution offset between visits.
            self.unaccounted_baseline = None;
            self.cancel_telemetry_timers();
            self.measuring_footprint = false;
            self.auto_sample_due = Some(now + MEMORY_REFRESH_SECS);
            self.settle_sample_due = Some(now + SETTLE_SAMPLE_SECS);
            true
        } else {
            self.sample_if_visible(now, false);
            true
        }
    }

    /// Switches panes from the sidebar; entering Memory samples immediately and shows the value.
    pub fn select_tab(&mut self, tab: SettingsTab, now: f64) -> bool {
        if !self.model.select_tab(tab) {
            self.sync_alloc_counting();
            return false;
        }
        self.sync_alloc_counting();
        if matches!(tab, SettingsTab::MemoryAndPerformance) {
            // Entry uses the cheap gauges so the full sampler walk does not contend with the
            // switch frame. The full sample stays on the settle deadline (2.5 s), off the
            // interaction critical path.
            self.settled_footprint_bytes = None;
            // See `select_tab_presampled`: the fresh counting session rebaselines the
            // unaccounted delta at its first full sample.
            self.unaccounted_baseline = None;
            self.cancel_telemetry_timers();
            self.measuring_footprint = false;
            if self.light_sampler.is_some() {
                self.auto_sample_due = Some(now);
            } else {
                self.rapid_sample_due = Some(now);
            }
            self.settle_sample_due = Some(now + SETTLE_SAMPLE_SECS);
            true
        } else {
            self.sample_if_visible(now, false);
            true
        }
    }

    /// Handles a hide/show transition.
    pub fn handle_visibility(&mut self, visible: bool, now: f64) {
        if self.model.is_visible() == visible {
            self.sync_alloc_counting();
            return;
        }
        if visible {
            self.unaccounted_baseline = None;
            self.session_peak_bytes = 0;
            self.settled_footprint_bytes = None;
        }
        self.model.set_visible(visible);
        self.sync_alloc_counting();
        if visible {
            self.sample_if_visible(now, true);
        } else {
            self.cancel_telemetry_timers();
            self.measuring_footprint = false;
        }
    }

    /// Cancels every timer immediately when the window closes.
    pub fn handle_close(&mut self) {
        self.model.set_visible(false);
        self.sync_alloc_counting();
        self.cancel_telemetry_timers();
        self.measuring_footprint = false;
        self.unaccounted_baseline = None;
    }

    /// Samples on demand (Refresh) and shows the value immediately.
    pub fn refresh_telemetry(&mut self) -> bool {
        if self.model.should_poll_telemetry() {
            let sampled = self.sample_now();
            self.measuring_footprint = false;
            sampled
        } else {
            false
        }
    }

    /// Emits Force Deep Dormant without sampling; the telemetry queue samples at the rapid
    /// follow-up deadline instead.
    pub fn trigger_force_deep_dormant_deferred(&mut self, now: f64) -> bool {
        let action = self.model.force_deep_dormant();
        self.emit(Some(action));
        if self.model.should_poll_telemetry() {
            self.measuring_footprint = false;
            self.rapid_sample_due = Some(now + FORCE_DORMANT_FOLLOWUP_SECS);
            true
        } else {
            false
        }
    }

    /// Emits Force Deep Dormant, samples immediately, and schedules the one rapid follow-up.
    pub fn trigger_force_deep_dormant(&mut self, now: f64) -> bool {
        let action = self.model.force_deep_dormant();
        self.emit(Some(action));
        if self.model.should_poll_telemetry() {
            let _ = self.sample_now();
            self.measuring_footprint = false;
            self.rapid_sample_due = Some(now + FORCE_DORMANT_FOLLOWUP_SECS);
            true
        } else {
            false
        }
    }

    /// Schedules one full sample as a rapid deadline without sampling on the calling
    /// thread. The telemetry worker runs it and seeds the allocation-counting baseline
    /// from the malloc zone there, so a main-thread caller (tab switch, window keying)
    /// only flips the gate and never pays the zone walk (away tab-2 commit budget).
    pub fn schedule_rapid_sample(&mut self, now: f64) {
        if self.model.should_poll_telemetry() {
            self.measuring_footprint = false;
            let due = self.rapid_sample_due.map_or(now, |due| due.min(now));
            self.rapid_sample_due = Some(due);
        }
    }

    /// Re-arms the 1 Hz refresh when the Memory pane becomes the key window.
    pub fn enable_auto_refresh(&mut self, now: f64) {
        if self.model.should_poll_telemetry() {
            // Preserve an earlier entry deadline (the cheap switch sample) instead of pushing
            // it out by a full heartbeat.
            let next = now + MEMORY_REFRESH_SECS;
            self.auto_sample_due = Some(self.auto_sample_due.map_or(next, |due| due.min(next)));
        }
    }

    /// Servicing hook for the native window's one-shot timer; never schedules a thread.
    pub fn poll(&mut self, now: f64) -> bool {
        self.poll_with_auto(now, true)
    }

    /// Opens visibly onto `tab` without sampling on the calling thread. The first sample is
    /// scheduled as a rapid deadline and runs on the telemetry queue.
    pub fn open_on_tab_deferred(&mut self, tab: SettingsTab, now: f64) {
        self.model.set_visible(true);
        self.model.select_tab(tab);
        self.unaccounted_baseline = None;
        self.session_peak_bytes = 0;
        self.settled_footprint_bytes = None;
        self.cancel_telemetry_timers();
        self.sync_alloc_counting();
        if self.model.should_poll_telemetry() {
            self.measuring_footprint = true;
            self.rapid_sample_due = Some(now);
            self.settle_sample_due = Some(now + SETTLE_SAMPLE_SECS);
        } else {
            self.measuring_footprint = false;
        }
    }

    /// Which sample is due now, without sampling. The settle/rapid deadlines clear here so a
    /// crash or a cancelled queue cannot re-request them forever.
    pub fn telemetry_due(&mut self, now: f64, allow_auto: bool) -> Option<TelemetryPlan> {
        // Covers any direct `model_mut()` visibility/tab change that bypassed a session
        // transition above; the alloc gate must never outlive the Memory pane.
        self.sync_alloc_counting();
        if !allow_auto {
            self.auto_sample_due = None;
        }
        if !self.model.should_poll_telemetry() {
            self.cancel_telemetry_timers();
            self.measuring_footprint = false;
            return None;
        }
        let settle_ready = self.settle_sample_due.is_some_and(|due| now >= due);
        let rapid_ready = self.rapid_sample_due.is_some_and(|due| now >= due);
        let auto_ready = self.auto_sample_due.is_some_and(|due| now >= due);
        if !(settle_ready || rapid_ready || auto_ready) {
            return None;
        }
        if settle_ready {
            self.settle_sample_due = None;
        }
        if rapid_ready {
            self.rapid_sample_due = None;
        }
        if settle_ready || rapid_ready {
            self.measuring_footprint = false;
        }
        if auto_ready {
            self.auto_sample_due = Some(now + MEMORY_REFRESH_SECS);
        }
        Some(if settle_ready || rapid_ready {
            TelemetryPlan::Full
        } else {
            TelemetryPlan::Light
        })
    }

    /// Applies a full sample produced on the telemetry queue.
    pub fn apply_full_sample(&mut self, sample: MemoryTelemetry) -> bool {
        if self.unaccounted_baseline.is_none()
            && !self.measuring_footprint
            && sample.unaccounted_bytes.is_some()
        {
            self.unaccounted_baseline = sample.unaccounted_bytes;
        }
        let changed = self.model.update_telemetry(sample);
        self.session_peak_bytes = self
            .session_peak_bytes
            .max(self.model.telemetry().footprint_bytes);
        changed
    }

    /// Applies a light sample produced on the telemetry queue.
    pub fn apply_light_sample(&mut self, usage: SettingsLightUsage) -> bool {
        self.sample_seq = self.sample_seq.wrapping_add(1);
        let mut sample = self.model.telemetry().clone();
        sample.footprint_bytes = usage.footprint_bytes;
        sample.footprint_peak_bytes = sample.footprint_peak_bytes.max(usage.footprint_peak_bytes);
        sample.resident_bytes = usage.resident_bytes;
        sample.cpu_pct = usage.cpu_pct;
        sample.open_fds = usage.open_fds;
        sample.phase = self.model.notch_phase();
        sample.sample_seq = self.sample_seq;
        let changed = self.model.update_telemetry(sample);
        self.session_peak_bytes = self
            .session_peak_bytes
            .max(self.model.telemetry().footprint_bytes);
        changed
    }

    /// Like [`Self::poll`], but an inactive/background window stops the visible refresh after
    /// its current tick. One-shot settle and Trim follow-up samples still fire.
    pub fn poll_with_auto(&mut self, now: f64, allow_auto: bool) -> bool {
        if !allow_auto {
            self.auto_sample_due = None;
        }
        if !self.model.should_poll_telemetry() {
            self.cancel_telemetry_timers();
            self.measuring_footprint = false;
            return false;
        }
        let settle_ready = self.settle_sample_due.is_some_and(|due| now >= due);
        let rapid_ready = self.rapid_sample_due.is_some_and(|due| now >= due);
        let auto_ready = self.auto_sample_due.is_some_and(|due| now >= due);
        if !(settle_ready || rapid_ready || auto_ready) {
            return false;
        }
        if settle_ready {
            self.settle_sample_due = None;
        }
        if rapid_ready {
            self.rapid_sample_due = None;
        }
        if settle_ready || rapid_ready {
            self.measuring_footprint = false;
        }
        if auto_ready {
            self.auto_sample_due = Some(now + MEMORY_REFRESH_SECS);
        }
        if settle_ready || rapid_ready {
            let sampled = self.sample_now();
            if settle_ready {
                self.settled_footprint_bytes = Some(self.model.telemetry().footprint_bytes);
            }
            sampled
        } else {
            self.sample_light()
        }
    }

    /// Calendar prompt: persists the enabled preference and then asks macOS for access.
    pub fn request_calendar_access(&mut self) -> bool {
        let Some(action) = self.model.request_calendar_access() else {
            return false;
        };
        let config = self.model.config().clone();
        self.emit(Some(SettingsAction::ConfigChanged(Box::new(config))));
        self.emit(Some(action));
        true
    }

    /// Display picker selection; emits the persisted config when it changed.
    pub fn select_display(&mut self, uuid: Option<String>) -> bool {
        let action = self.model.select_display(uuid);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_auto_switch_display(&mut self, enabled: bool) -> bool {
        let action = self.model.set_auto_switch_display(enabled);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_fullscreen_auto_hide(&mut self, policy: FullscreenAutoHide) -> bool {
        let action = self.model.set_fullscreen_auto_hide(policy);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_hover_delay_ms(&mut self, ms: u64) -> bool {
        let action = self.model.set_hover_delay_ms(ms);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_compact_pill_layout(&mut self, layout: CompactPillLayout) -> bool {
        let action = self.model.set_compact_pill_layout(layout);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_motion_speed(&mut self, speed: f32) -> bool {
        let action = self.model.set_motion_speed(speed);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_motion_speed_tier(&mut self, tier: MotionSpeedTier) -> bool {
        let action = self.model.set_motion_speed_tier(tier);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_deep_dormant_secs(&mut self, secs: u64) -> bool {
        let action = self.model.set_deep_dormant_secs(secs);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_exclude_from_capture(&mut self, excluded: bool) -> bool {
        let action = self.model.set_exclude_from_capture(excluded);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_show_menu_bar_icon(&mut self, visible: bool) -> bool {
        let action = self.model.set_show_menu_bar_icon(visible);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_universal_media_remote(&mut self, enabled: bool) -> bool {
        let action = self.model.set_universal_media_remote(enabled);
        let changed = action.is_some();
        self.emit(action);
        changed
    }

    pub fn set_calendar_enabled(&mut self, enabled: bool) -> bool {
        let action = self.model.set_calendar_enabled(enabled);
        let changed = action.is_some();
        self.emit(action);
        changed
    }
}
