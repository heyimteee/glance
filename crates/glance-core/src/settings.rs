//! Pure, deterministic Settings window controller across General, Media & Calendar,
//! and Memory & Performance tabs.
//!
//! Enforces the zero-timer invariant: on-demand `procwatch` sampling is permitted ONLY while
//! `visible && active_tab == SettingsTab::MemoryAndPerformance`.

use crate::calendar::CalendarAuthStatus;
use crate::config::{AppConfig, FullscreenAutoHide};
use crate::display::DisplayGeometry;
use crate::machine::NotchPhase;
use crate::media_adapter::MediaHelperInfo;
use crate::motion::{MotionSpec, MotionSpeed, MotionSpeedTier};
use crate::platform::SettingsTab;
use crate::telemetry::MemoryTelemetry;

/// Minimum configurable hover-to-expand delay in milliseconds.
pub const HOVER_DELAY_MS_MIN: u64 = 0;
/// Maximum configurable hover-to-expand delay in milliseconds.
pub const HOVER_DELAY_MS_MAX: u64 = 600;
/// Stepped hover-to-expand increments (`50 ms`).
pub const HOVER_DELAY_STEP_MS: u64 = 50;

/// Minimum configurable Deep Dormant quiet window in seconds.
pub const DEEP_DORMANT_SECS_MIN: u64 = 15;
/// Maximum configurable Deep Dormant quiet window in seconds.
pub const DEEP_DORMANT_SECS_MAX: u64 = 300;
/// Preset Deep Dormant quiet-window stops exposed in Settings.
pub const DEEP_DORMANT_PRESETS_SECS: &[u64] = &[15, 30, 60, 120, 300];

/// Whether a Settings open activates Glance.
///
/// Settings is a normal native window: the default open activates Glance and restores the app
/// the user came from on close. Background/gate opens (`#48` builds the gate) only show the
/// window, never activate, and therefore start no focus session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsOpenMode {
    /// Native focus: activate on open, restore the previous app on close.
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

/// Actions emitted by [`SettingsModel`] back to the running notch host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    /// Updated full [`AppConfig`] to apply live on the notch and persist atomically to TOML.
    ConfigChanged(Box<AppConfig>),
    /// User clicked the Calendar permission prompt CTA inside Settings.
    RequestCalendarAccess,
    /// User clicked the one-click "Force Deep Dormant & Trim Caches" button.
    ForceDeepDormant,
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

    /// Strict zero-timer invariant: live `procwatch` polling runs ONLY when the Settings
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

    pub fn select_display(&mut self, uuid: Option<String>) -> Option<SettingsAction> {
        let normalized = uuid.filter(|s| !s.is_empty());
        if self.config.preferred_display_uuid == normalized {
            return None;
        }
        self.config.preferred_display_uuid = normalized;
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn set_auto_switch_display(&mut self, enabled: bool) -> Option<SettingsAction> {
        if self.config.auto_switch_display == enabled {
            return None;
        }
        self.config.auto_switch_display = enabled;
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn set_fullscreen_auto_hide(
        &mut self,
        policy: FullscreenAutoHide,
    ) -> Option<SettingsAction> {
        if self.config.fullscreen_auto_hide == policy {
            return None;
        }
        self.config.fullscreen_auto_hide = policy;
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn set_hover_delay_ms(&mut self, ms: u64) -> Option<SettingsAction> {
        let clamped = ms.clamp(HOVER_DELAY_MS_MIN, HOVER_DELAY_MS_MAX);
        if self.config.hover_delay_ms == clamped {
            return None;
        }
        self.config.hover_delay_ms = clamped;
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    /// Sets the shared animation-speed multiplier, clamped to `0.5×`–`2.0×`.
    pub fn set_motion_speed(&mut self, speed: f32) -> Option<SettingsAction> {
        let speed = MotionSpeed::new(speed);
        if self.config.motion_speed == speed {
            return None;
        }
        self.config.motion_speed = speed;
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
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
        let clamped = secs.clamp(DEEP_DORMANT_SECS_MIN, DEEP_DORMANT_SECS_MAX);
        if self.config.deep_dormant_secs == clamped {
            return None;
        }
        self.config.deep_dormant_secs = clamped;
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn set_exclude_from_capture(&mut self, excluded: bool) -> Option<SettingsAction> {
        if self.config.exclude_from_capture == excluded {
            return None;
        }
        self.config.exclude_from_capture = excluded;
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn set_show_menu_bar_icon(&mut self, visible: bool) -> Option<SettingsAction> {
        if self.config.show_menu_bar_icon == visible {
            return None;
        }
        self.config.show_menu_bar_icon = visible;
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn set_universal_media_remote(&mut self, enabled: bool) -> Option<SettingsAction> {
        if self.config.universal_media_remote == enabled {
            return None;
        }
        self.config.universal_media_remote = enabled;
        self.media_helper = if enabled {
            MediaHelperInfo::idle()
        } else {
            MediaHelperInfo::disabled()
        };
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn set_calendar_enabled(&mut self, enabled: bool) -> Option<SettingsAction> {
        if self.config.calendar_enabled == enabled {
            return None;
        }
        self.config.calendar_enabled = enabled;
        self.calendar_auth = if enabled {
            CalendarAuthStatus::NotDetermined
        } else {
            CalendarAuthStatus::Disabled
        };
        self.bump_revision();
        Some(SettingsAction::ConfigChanged(Box::new(self.config.clone())))
    }

    pub fn request_calendar_access(&mut self) -> Option<SettingsAction> {
        if matches!(
            self.calendar_auth,
            CalendarAuthStatus::Authorized | CalendarAuthStatus::Denied
        ) {
            return None;
        }
        self.config.calendar_enabled = true;
        self.calendar_auth = CalendarAuthStatus::NotDetermined;
        self.bump_revision();
        Some(SettingsAction::RequestCalendarAccess)
    }

    pub fn force_deep_dormant(&mut self) -> SettingsAction {
        self.bump_revision();
        SettingsAction::ForceDeepDormant
    }

    /// Synchronizes live state pushed from the running notch overlay into Settings.
    pub fn sync_from_notch(
        &mut self,
        config: AppConfig,
        displays: Vec<DisplayGeometry>,
        calendar_auth: CalendarAuthStatus,
        phase: NotchPhase,
    ) -> bool {
        let changed = self.config != config
            || self.displays != displays
            || self.calendar_auth != calendar_auth
            || self.notch_phase != phase;
        if !changed {
            return false;
        }
        self.config = config;
        self.displays = displays;
        self.calendar_auth = calendar_auth;
        self.notch_phase = phase;
        self.telemetry.phase = phase;
        self.bump_revision();
        true
    }

    pub fn update_telemetry(&mut self, telemetry: MemoryTelemetry) -> bool {
        if self.telemetry == telemetry {
            return false;
        }
        self.notch_phase = telemetry.phase;
        self.telemetry = telemetry;
        self.bump_revision();
        true
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}
