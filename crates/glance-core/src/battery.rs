//! Pure, zero-allocation event-driven Battery & Low Power Mode domain model.
//!
//! Tracks live battery telemetry streamed from macOS IOKit (`IOPSNotificationCreateRunLoopSource`)
//! and `NSProcessInfoPowerStateDidChangeNotification` with zero polling timers, edge-triggered
//! transient alerts (`PluggedIn`, `Unplugged`, `LowBattery`), and core-owned dismissal.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Deadline action requested by a battery transition.
///
/// The battery state itself keeps no timer table; the core notch machine owns the single
/// `BatteryAlertDismiss` deadline slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AlertDeadline {
    /// Leave any existing dismissal deadline untouched.
    Keep,
    /// Arm or replace the dismissal deadline with this duration.
    Arm(Duration),
    /// Cancel any pending dismissal deadline.
    Cancel,
}

/// Battery percentage threshold at or below which an unplugged Mac triggers a low-battery alert.
pub const LOW_BATTERY_THRESHOLD_PCT: u8 = 20;

/// Default auto-dismiss duration for transient compact battery alert pills.
pub const DEFAULT_BATTERY_ALERT_DURATION: Duration = Duration::from_secs(3);

/// Semantic visual accent for battery indicators in compact alert pills and the expanded header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BatteryAccent {
    /// Standard unplugged state above the low-battery threshold.
    Normal,
    /// Connected to AC power / actively charging (system green).
    Charging,
    /// macOS Low Power Mode is active (system yellow/amber).
    LowPower,
    /// Unplugged at or below [`LOW_BATTERY_THRESHOLD_PCT`] without Low Power Mode (system red).
    LowBattery,
}

/// Transient compact live-activity alert category triggered by battery state transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BatteryAlertKind {
    /// AC power was connected.
    PluggedIn,
    /// AC power was disconnected.
    Unplugged,
    /// Battery crossed into `<= 20%` while running on battery (edge-triggered once per drop).
    LowBattery,
}

impl BatteryAlertKind {
    /// Concise left-wing label sized to fit cleanly beside the hardware notch.
    pub const fn status_label(self, snapshot: Option<BatterySnapshot>) -> &'static str {
        match self {
            Self::PluggedIn => match snapshot {
                Some(s) if s.is_charging => "Charging",
                Some(s) if s.level_pct >= 100 => "Charged",
                _ => "Plugged In",
            },
            Self::Unplugged => "Unplugged",
            Self::LowBattery => "Low Battery",
        }
    }
}

/// Compact value snapshot of the internal MacBook battery and power state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BatterySnapshot {
    /// Battery charge percentage clamped to `0..=100`.
    pub level_pct: u8,
    /// `true` when connected to AC power (`Power Source State == "AC Power"`).
    pub is_plugged: bool,
    /// `true` when the battery is actively charging (`Is Charging == true`).
    pub is_charging: bool,
    /// `true` when macOS Low Power Mode is enabled.
    pub is_low_power: bool,
    /// Estimated minutes until fully charged when actively charging (`None` if unknown or not charging).
    pub minutes_to_full: Option<u32>,
}

impl BatterySnapshot {
    /// Constructs a normalized battery snapshot (clamping percentage and clearing
    /// non-charging or zero time-to-full estimates).
    pub const fn new(
        level_pct: u8,
        is_plugged: bool,
        is_charging: bool,
        is_low_power: bool,
        minutes_to_full: Option<u32>,
    ) -> Self {
        let clamped_pct = if level_pct > 100 { 100 } else { level_pct };
        let plugged = is_plugged || is_charging;
        let time_to_full = match minutes_to_full {
            Some(m) if is_charging && m > 0 => Some(m),
            _ => None,
        };
        Self {
            level_pct: clamped_pct,
            is_plugged: plugged,
            is_charging,
            is_low_power,
            minutes_to_full: time_to_full,
        }
    }

    /// Returns a normalized copy of this snapshot.
    pub const fn normalized(self) -> Self {
        Self::new(
            self.level_pct,
            self.is_plugged,
            self.is_charging,
            self.is_low_power,
            self.minutes_to_full,
        )
    }

    /// `true` when running on battery at or below [`LOW_BATTERY_THRESHOLD_PCT`].
    pub const fn is_low_battery(self) -> bool {
        !self.is_plugged && self.level_pct <= LOW_BATTERY_THRESHOLD_PCT
    }

    /// Charge fill fraction in `0.0..=1.0`.
    pub const fn fill_fraction(self) -> f32 {
        let clamped = if self.level_pct > 100 {
            100
        } else {
            self.level_pct
        };
        (clamped as f32) / 100.0
    }

    /// Resolves the macOS-faithful semantic accent color for this power state.
    ///
    /// Precedence matches macOS menu bar behavior: Low Power Mode (amber) overrides
    /// standard/low-battery tint while keeping the bolt icon independent when charging.
    pub const fn accent(self) -> BatteryAccent {
        if self.is_low_power {
            BatteryAccent::LowPower
        } else if self.is_charging || self.is_plugged {
            BatteryAccent::Charging
        } else if self.is_low_battery() {
            BatteryAccent::LowBattery
        } else {
            BatteryAccent::Normal
        }
    }

    /// Formats a compact human-readable time-to-full string (e.g., `"42m"`, `"1h 15m"`, `"2h"`).
    pub fn time_to_full_label(self) -> Option<String> {
        let mins = self
            .minutes_to_full
            .filter(|&m| self.is_charging && m > 0)?;
        let hours = mins / 60;
        let rem = mins % 60;
        Some(match (hours, rem) {
            (0, m) => format!("{m}m"),
            (h, 0) => format!("{h}h"),
            (h, m) => format!("{h}h {m}m"),
        })
    }
}

/// Event-driven battery state machine with edge-triggered alerts and core-owned dismissal.
#[derive(Clone, Debug)]
pub struct BatteryState {
    snapshot: Option<BatterySnapshot>,
    active_alert: Option<BatteryAlertKind>,
    low_battery_notified: bool,
    last_low_power_override: Option<bool>,
    alert_duration: Duration,
    revision: u64,
}

impl Default for BatteryState {
    fn default() -> Self {
        Self::new(DEFAULT_BATTERY_ALERT_DURATION)
    }
}

impl BatteryState {
    pub fn new(alert_duration: Duration) -> Self {
        Self {
            snapshot: None,
            active_alert: None,
            low_battery_notified: false,
            last_low_power_override: None,
            alert_duration,
            revision: 0,
        }
    }

    pub const fn snapshot(&self) -> Option<BatterySnapshot> {
        self.snapshot
    }

    pub const fn active_alert(&self) -> Option<BatteryAlertKind> {
        self.active_alert
    }

    pub const fn has_active_alert(&self) -> bool {
        self.active_alert.is_some()
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub const fn alert_duration(&self) -> Duration {
        self.alert_duration
    }

    /// Directly sets battery snapshot and optional active alert for deterministic `--scene` snapshots.
    pub fn set_for_scene(
        &mut self,
        snapshot: Option<BatterySnapshot>,
        alert: Option<BatteryAlertKind>,
    ) {
        self.snapshot = snapshot.map(BatterySnapshot::normalized);
        self.active_alert = alert;
        self.low_battery_notified = self.snapshot.is_some_and(BatterySnapshot::is_low_battery);
        self.last_low_power_override = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Applies an event-driven battery snapshot update from IOKit.
    ///
    /// - The very first `Some(snapshot)` seeds state silently without firing a startup alert.
    /// - Subsequent updates edge-trigger `PluggedIn`, `Unplugged`, or one-shot `LowBattery`
    ///   alerts and report the shared dismissal deadline change for the caller to arm.
    pub(crate) fn on_updated(&mut self, next: Option<BatterySnapshot>) -> AlertDeadline {
        let Some(raw_next) = next else {
            return self.clear_battery_source();
        };

        let mut normalized = raw_next.normalized();
        let Some(prev) = self.snapshot else {
            // Initial startup snapshot: seed cleanly with ZERO alert.
            if let Some(lpm) = self.last_low_power_override.take() {
                normalized.is_low_power = lpm;
            }
            self.snapshot = Some(normalized);
            self.low_battery_notified = normalized.is_low_battery();
            self.revision = self.revision.wrapping_add(1);
            return AlertDeadline::Keep;
        };

        self.last_low_power_override = None;
        if prev == normalized {
            return AlertDeadline::Keep;
        }

        self.snapshot = Some(normalized);
        self.revision = self.revision.wrapping_add(1);

        let triggered = if !prev.is_plugged && normalized.is_plugged {
            self.low_battery_notified = false;
            Some(BatteryAlertKind::PluggedIn)
        } else if prev.is_plugged && !normalized.is_plugged {
            // Unplugging when already low triggers `Unplugged` and latches low-battery
            // so the next 1% drop does not immediately fire a duplicate alert.
            self.low_battery_notified = normalized.is_low_battery();
            Some(BatteryAlertKind::Unplugged)
        } else if normalized.is_plugged || normalized.level_pct > LOW_BATTERY_THRESHOLD_PCT {
            self.low_battery_notified = false;
            None
        } else if !self.low_battery_notified {
            self.low_battery_notified = true;
            Some(BatteryAlertKind::LowBattery)
        } else {
            None
        };

        if let Some(kind) = triggered {
            self.activate_timed_alert(kind)
        } else {
            AlertDeadline::Keep
        }
    }

    /// Applies an event-driven Low Power Mode change from `NSProcessInfo`.
    ///
    /// Updates the live battery accent and bumps `revision` without waking Dormant into
    /// a spurious plug/unplug alert.
    pub(crate) fn on_low_power_mode_changed(&mut self, enabled: bool) {
        if let Some(mut snap) = self.snapshot {
            if snap.is_low_power != enabled {
                snap.is_low_power = enabled;
                self.snapshot = Some(snap);
                self.revision = self.revision.wrapping_add(1);
            }
        } else {
            self.last_low_power_override = Some(enabled);
        }
    }

    /// Manual override hook preserving `PlatformEvent::BatteryAlertChanged` compatibility.
    pub(crate) fn on_manual_alert_changed(&mut self, active: bool) -> AlertDeadline {
        if active {
            if self.active_alert.is_none() {
                self.active_alert = Some(BatteryAlertKind::PluggedIn);
                self.revision = self.revision.wrapping_add(1);
            }
            AlertDeadline::Cancel
        } else {
            self.dismiss_alert();
            AlertDeadline::Cancel
        }
    }

    /// Handles a core-owned `BatteryAlertDismiss` deadline firing.
    ///
    /// Returns `true` if the active alert was dismissed (caller should reconcile notch phase).
    pub(crate) fn on_dismiss_timer_fired(&mut self) -> bool {
        if self.active_alert.take().is_some() {
            self.revision = self.revision.wrapping_add(1);
            true
        } else {
            false
        }
    }

    /// Clears any active transient battery alert. The caller cancels the shared deadline slot.
    pub(crate) fn dismiss_alert(&mut self) -> bool {
        let had_alert = self.active_alert.take().is_some();
        if had_alert {
            self.revision = self.revision.wrapping_add(1);
        }
        had_alert
    }

    fn activate_timed_alert(&mut self, kind: BatteryAlertKind) -> AlertDeadline {
        self.active_alert = Some(kind);
        if self.alert_duration.is_zero() {
            AlertDeadline::Cancel
        } else {
            AlertDeadline::Arm(self.alert_duration)
        }
    }

    fn clear_battery_source(&mut self) -> AlertDeadline {
        let had_snapshot = self.snapshot.take().is_some();
        self.low_battery_notified = false;
        self.last_low_power_override = None;
        let had_alert = self.active_alert.take().is_some();
        if had_snapshot || had_alert {
            self.revision = self.revision.wrapping_add(1);
        }
        AlertDeadline::Cancel
    }
}
