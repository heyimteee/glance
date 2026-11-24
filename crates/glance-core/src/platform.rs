use std::time::Duration;

use rune_core::machine::Attempt;

use crate::display::DisplayGeometry;

/// Timer categories scheduled by the core notch state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimerKind {
    /// Hover-to-expand delay before opening from dormant or compact pill.
    HoverEnter,
    /// Grace delay after pointer leaves the expanded notch before collapsing.
    HoverLeave,
    /// Quiet window in `WarmDormant` before parking the Metal surface in `DeepDormant`.
    DeepDormant,
}

/// Overlay pointer hit-testing policy emitted across the `PlatformBridge` seam.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlayInputMode {
    /// Click-through with zero pointer polling (`OverlayInput::None`).
    #[default]
    None,
    /// Only `.hit()` elements intercept pointer events (`OverlayInput::Regions`).
    Regions,
}

/// Events entering Glance's core state machine across the `PlatformBridge` seam.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformEvent {
    /// Connected displays changed (startup snapshot or screen parameter notification).
    DisplaysChanged(Vec<DisplayGeometry>),
    /// Pointer entered the notch silhouette or top-center passive wake zone.
    PointerEnteredNotch,
    /// Pointer left the notch silhouette or top-center passive wake zone.
    PointerLeftNotch,
    /// A file/content drag entered the top-center notch wake zone or drop target.
    DragEnteredNotch,
    /// The active file/content drag left the notch wake zone or finished.
    DragLeftNotch,
    /// Primary click inside the notch silhouette.
    NotchClicked,
    /// Explicit open/collapse toggle (e.g., menu bar item or global shortcut).
    ToggleNotch,
    /// Escape key pressed while the notch is expanded.
    EscapePressed,
    /// Music live activity became active (`true`) or returned to idle (`false`).
    MediaActivityChanged { active: bool },
    /// Transient battery live-activity alert became active (`true`) or finished (`false`).
    BatteryAlertChanged { active: bool },
    /// Auto-collapse close fence (e.g., AirDrop/Share sheet or context menu is open).
    SetCloseFence { fenced: bool },
    /// Explicit request to park the Metal surface and trim ephemeral caches immediately.
    ForceDeepDormant,
    /// A previously scheduled one-shot timer fired with its fencing [`Attempt`].
    TimerFired { kind: TimerKind, attempt: Attempt },
}

/// Commands emitted by Glance's core state machine across the `PlatformBridge` seam.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformCommand {
    /// Target the overlay at a specific macOS `CGDirectDisplayID` (`None` = primary display).
    SetOverlayDisplay { display_id: Option<u32> },
    /// Resize the overlay surface in logical points.
    ResizeOverlay { width: f32, height: f32 },
    /// Configure overlay pointer hit-testing mode (`None` in Dormant eliminates 120 Hz poll).
    SetOverlayInput(OverlayInputMode),
    /// Show/reveal the overlay surface (instant ~0.4 ms from WarmDormant, unpark from DeepDormant).
    ShowOverlay,
    /// Enter Tier 0a Warm Dormant: visually hidden compact retained surface with zero drawable
    /// callbacks and sub-5 ms reveal.
    EnterWarmDormant,
    /// Enter Tier 0b Deep Dormant: hide overlay & park/release Metal surface, panel, and GPU.
    ParkGpuSurface,
    /// Flush ephemeral artwork/thumbnail/staging caches on Deep Dormant entry or manual trim.
    TrimEphemeralCaches,
    /// Enable or disable the passive global top-edge hover & drag wake monitor.
    SetPassiveEdgeMonitor { enabled: bool },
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
    overlay_visible: bool,
    gpu_parked: bool,
    passive_edge_monitor_enabled: bool,
    overlay_input: OverlayInputMode,
    overlay_size: Option<(f32, f32)>,
    cache_trim_count: u32,
}

impl FakePlatform {
    pub fn new(displays: Vec<DisplayGeometry>) -> Self {
        Self {
            displays,
            ..Self::default()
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

    pub const fn overlay_visible(&self) -> bool {
        self.overlay_visible
    }

    pub const fn gpu_parked(&self) -> bool {
        self.gpu_parked
    }

    pub const fn passive_edge_monitor_enabled(&self) -> bool {
        self.passive_edge_monitor_enabled
    }

    pub const fn overlay_input(&self) -> OverlayInputMode {
        self.overlay_input
    }

    pub const fn overlay_size(&self) -> Option<(f32, f32)> {
        self.overlay_size
    }

    pub const fn cache_trim_count(&self) -> u32 {
        self.cache_trim_count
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
            PlatformCommand::ResizeOverlay { width, height } => {
                self.overlay_size = Some((*width, *height));
            }
            PlatformCommand::SetOverlayInput(mode) => {
                self.overlay_input = *mode;
            }
            PlatformCommand::ShowOverlay => {
                self.overlay_visible = true;
                self.gpu_parked = false;
            }
            PlatformCommand::EnterWarmDormant => {
                self.overlay_visible = false;
                self.gpu_parked = false;
            }
            PlatformCommand::ParkGpuSurface => {
                self.overlay_visible = false;
                self.gpu_parked = true;
            }
            PlatformCommand::TrimEphemeralCaches => {
                self.cache_trim_count = self.cache_trim_count.saturating_add(1);
            }
            PlatformCommand::SetPassiveEdgeMonitor { enabled } => {
                self.passive_edge_monitor_enabled = *enabled;
            }
            PlatformCommand::SetOverlayDisplay { .. } | PlatformCommand::RequestOverlayKeys => {}
        }
        self.commands.push(command);
    }
}
