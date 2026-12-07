//! Renderer-independent end-to-end driver seam for the Glance notch.
//!
//! `glance-core` owns the pure state machine (seams 1 and 2) and `glance-ui` renders it through
//! Rune today. This crate owns **seam 3**: a running app driven only by platform events and
//! virtual time, observed through a small content model that says what the notch is showing and
//! what actions it dispatched.
//!
//! The seam is [`NotchDriver`]. [`CoreNotchDriver`] is the reference adapter over
//! [`glance_core::machine::NotchSession`] + [`glance_core::platform::FakePlatform`]. The v1.4.0
//! native notch implements the same trait in place of the Rune view; the parity suite in
//! `tests/notch_e2e.rs` then runs against both without a single scenario change. No type in this
//! interface comes from Rune.

use std::time::Duration;

use glance_core::display::{DisplayGeometry, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, OverlayInputMode};

pub use glance_core::battery::{BatteryAlertKind, BatterySnapshot};
pub use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekRequest, CalendarWeekSnapshot,
};
pub use glance_core::display::DisplayFullscreenState;
pub use glance_core::drop::DropZone;
pub use glance_core::machine::{NotchPhase, NotchPhase as Phase};
pub use glance_core::machine::{NotchTab, NotchTab as Tab};
pub use glance_core::media::{MediaCommand, MediaProvider, MediaTrack, PlaybackState, RepeatMode};
pub use glance_core::platform::{PlatformCommand, PlatformCommand as Action, ShelfClipboardItem};
pub use glance_core::platform::{PlatformEvent, PlatformEvent as Event};
pub use glance_core::platform::{SettingsTab, TrayAction};
pub use glance_core::platform::{TimerKind, TimerKind as Timer};
pub use glance_core::share::ShareTarget;

pub mod live;
pub use glance_core::shelf::ShelfEntry;

/// One pending one-shot timer as observed across the seam.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingTimer {
    /// Timer category.
    pub kind: TimerKind,
    /// Time left until the deadline in virtual time; zero means due now.
    pub remaining: Duration,
}

/// A compact, renderer-independent view of the visible media content.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MediaContent {
    pub title: String,
    pub artist: String,
    pub provider: String,
    pub playing: bool,
    pub paused: bool,
    pub duration_secs: f64,
    pub position_secs: f64,
    pub position_known: bool,
}

/// A compact, renderer-independent view of the Calendar strip.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CalendarContent {
    pub enabled: bool,
    pub initialized: bool,
    pub auth: Option<String>,
    pub week_offset: i32,
    pub selected_day: usize,
    pub days: usize,
    pub items: usize,
    pub grant_prompt: bool,
}

/// A compact, renderer-independent view of the Shelf tray.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ShelfContent {
    pub items: usize,
    pub files: usize,
    pub texts: usize,
    pub page: usize,
    pub page_count: usize,
    pub visible_ids: Vec<String>,
    pub selected_ids: Vec<String>,
    pub highlighted: usize,
    pub thumbnails: usize,
}

/// A compact, renderer-independent view of an active drop.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DropContent {
    pub active: bool,
    pub zone: Option<DropZone>,
    pub rejection: Option<String>,
}

/// Everything a scenario may observe about the running notch.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct NotchContent {
    pub phase: NotchPhase,
    pub tab: NotchTab,
    pub hovered: bool,
    pub pointer_inside: bool,
    pub dimensions: Option<(f32, f32)>,
    pub overlay_visible: bool,
    pub overlay_input: OverlayInputMode,
    pub gpu_parked: bool,
    pub surface_warm: bool,
    pub passive_monitor: bool,
    pub paste_shortcut_registered: bool,
    pub keyboard_owned: bool,
    pub share_active: bool,
    pub close_fenced: bool,
    pub media_active: bool,
    pub media: Option<MediaContent>,
    pub battery_alert: Option<BatteryAlertKind>,
    pub calendar: CalendarContent,
    pub shelf: ShelfContent,
    pub drop: DropContent,
}

/// Seam 3: a running Glance notch driven by events and virtual time.
///
/// Implementations own their platform adapter (Rune today, native AppKit in v1.4.0) and expose
/// only what a behaviour test needs. `advance` is deterministic: it moves virtual time forward,
/// firing every due one-shot timer in deadline order.
pub trait NotchDriver {
    /// Dispatches one user/platform event exactly as the app would.
    fn dispatch(&mut self, event: PlatformEvent);

    /// Moves virtual time forward, firing due timers in order.
    fn advance(&mut self, by: Duration);

    /// Current lifecycle tier.
    fn phase(&self) -> NotchPhase;

    /// Snapshot of the visible content and platform state.
    fn content(&self) -> NotchContent;

    /// Drains the ordered actions dispatched since the previous call.
    fn take_actions(&mut self) -> Vec<PlatformCommand>;

    /// Pending one-shot timers, earliest first.
    fn timers(&self) -> Vec<PendingTimer>;

    /// Virtual time since app start.
    fn now(&self) -> Duration;

    /// Number of one-shot timer deadlines that have fired (wake evidence).
    fn timer_fires(&self) -> u64;

    /// Scheduling tolerance for real-time drivers. Virtual-time drivers return zero; a live
    /// driver uses this so a scenario can assert "just before" and "just after" a deadline
    /// without depending on OS sleep precision.
    fn timing_slack(&self) -> Duration {
        Duration::ZERO
    }

    /// Whether the host's frontmost app/key window/activation stayed unchanged, when the
    /// driver can observe it. Virtual drivers return `None`.
    fn focus_unchanged(&self) -> Option<bool> {
        None
    }

    /// Process footprint in MiB when the driver runs the real app.
    fn footprint_mb(&self) -> Option<f64> {
        None
    }

    /// Whether Glance activated itself (the focus contract violation), when observable.
    fn focus_stolen(&self) -> Option<bool> {
        None
    }
}

/// The reference driver used by the parity suite until the native notch lands.
pub struct CoreNotchDriver {
    session: NotchSession<FakePlatform>,
    now: Duration,
    deadlines: Vec<(TimerKind, Duration)>,
    actions: Vec<PlatformCommand>,
    keyboard_owned: bool,
    timer_fires: u64,
}

impl CoreNotchDriver {
    /// Starts the reference app on `displays` with the v1.3.0 default timings.
    pub fn new(displays: Vec<DisplayGeometry>) -> Self {
        Self::with_config(NotchConfig::default(), displays)
    }

    /// Starts the reference app with explicit timings.
    pub fn with_config(config: NotchConfig, displays: Vec<DisplayGeometry>) -> Self {
        let mut driver = Self {
            session: NotchSession::start(config, FakePlatform::new(displays)),
            now: Duration::ZERO,
            deadlines: Vec::new(),
            actions: Vec::new(),
            keyboard_owned: false,
            timer_fires: 0,
        };
        driver.collect_actions();
        driver
    }

    fn collect_actions(&mut self) {
        let platform = self.session.platform_mut();
        let commands = platform.commands().to_vec();
        platform.clear_commands();
        for command in &commands {
            match command {
                PlatformCommand::ScheduleTimer {
                    kind,
                    attempt,
                    delay,
                } => {
                    let _ = attempt;
                    self.deadlines.retain(|(k, _)| k != kind);
                    self.deadlines.push((*kind, self.now + *delay));
                }
                PlatformCommand::CancelTimer { kind } => {
                    self.deadlines.retain(|(k, _)| k != kind);
                }
                PlatformCommand::RequestOverlayKeys => self.keyboard_owned = true,
                PlatformCommand::ReleaseOverlayKeys => self.keyboard_owned = false,
                _ => {}
            }
        }
        self.actions.extend(commands);
    }

    /// Earliest deadline at or before `limit`.
    fn next_due(&self, limit: Duration) -> Option<(TimerKind, Duration)> {
        self.deadlines
            .iter()
            .filter(|(_, due)| *due <= limit)
            .min_by_key(|(_, due)| *due)
            .copied()
    }
}

impl NotchDriver for CoreNotchDriver {
    fn dispatch(&mut self, event: PlatformEvent) {
        self.session.dispatch(event);
        self.collect_actions();
    }

    fn advance(&mut self, by: Duration) {
        let limit = self.now + by;
        // Bound the loop: zero-delay timers may arm replacements, but the production machine
        // never creates an unbounded chain. A runaway is a real defect, so stop loudly.
        for _ in 0..10_000 {
            let Some((kind, due)) = self.next_due(limit) else {
                break;
            };
            self.deadlines.retain(|(k, _)| *k != kind);
            self.now = due;
            self.timer_fires += 1;
            if let Some(event) = self.session.platform_mut().fire_timer(kind) {
                self.session.dispatch(event);
            }
            self.collect_actions();
        }
        self.now = limit;
    }

    fn phase(&self) -> NotchPhase {
        self.session.machine().phase()
    }

    fn content(&self) -> NotchContent {
        let machine = self.session.machine();
        let platform = self.session.platform();
        let calendar = machine.calendar();
        let shelf = machine.shelf();
        let media = machine.media().track().map(|track| MediaContent {
            title: track.title.clone(),
            artist: track.artist.clone(),
            provider: track.provider.display_name().to_string(),
            playing: track.playback_state == PlaybackState::Playing,
            paused: track.playback_state == PlaybackState::Paused,
            duration_secs: track.duration_secs,
            position_secs: track.position_secs,
            position_known: track.position_known,
        });
        NotchContent {
            phase: machine.phase(),
            tab: machine.active_tab(),
            hovered: machine.is_hovered(),
            pointer_inside: machine.is_pointer_inside(),
            dimensions: platform.overlay_size(),
            overlay_visible: platform.overlay_visible(),
            overlay_input: platform.overlay_input(),
            gpu_parked: platform.gpu_parked(),
            surface_warm: platform.surface_warm(),
            passive_monitor: platform.passive_edge_monitor_enabled(),
            paste_shortcut_registered: platform.shelf_paste_shortcut_registered(),
            keyboard_owned: self.keyboard_owned,
            share_active: machine.share().is_active(),
            close_fenced: machine.is_close_fenced(),
            media_active: machine.is_media_active(),
            media,
            battery_alert: machine.battery().active_alert(),
            calendar: CalendarContent {
                enabled: calendar.is_enabled(),
                initialized: calendar.is_initialized(),
                auth: Some(format!("{:?}", calendar.auth_status())),
                week_offset: calendar.week_offset_weeks(),
                selected_day: calendar.selected_day(),
                days: calendar
                    .snapshot()
                    .map_or(0, |snapshot| snapshot.days().len()),
                items: calendar.snapshot().map_or(0, |snapshot| {
                    snapshot.days().iter().map(|day| day.items().len()).sum()
                }),
                grant_prompt: calendar.is_enabled()
                    && calendar.auth_status() == CalendarAuthStatus::NotDetermined,
            },
            shelf: ShelfContent {
                items: shelf.items().len(),
                files: shelf.file_count(),
                texts: shelf.text_count(),
                page: shelf.page(),
                page_count: shelf.page_count(),
                visible_ids: shelf
                    .visible_items()
                    .iter()
                    .map(|item| item.id().to_string())
                    .collect(),
                selected_ids: shelf.selected_ids().to_vec(),
                highlighted: shelf.highlighted_count(),
                thumbnails: shelf.thumbnail_cache_len(),
            },
            drop: DropContent {
                active: machine.drop().is_active(),
                zone: machine.drop().zone(),
                rejection: machine
                    .drop()
                    .rejection()
                    .map(|rejection| rejection.message().to_string()),
            },
        }
    }

    fn take_actions(&mut self) -> Vec<PlatformCommand> {
        std::mem::take(&mut self.actions)
    }

    fn timers(&self) -> Vec<PendingTimer> {
        let mut timers: Vec<PendingTimer> = self
            .deadlines
            .iter()
            .map(|(kind, due)| PendingTimer {
                kind: *kind,
                remaining: due.saturating_sub(self.now),
            })
            .collect();
        timers.sort_by_key(|timer| timer.remaining);
        timers
    }

    fn now(&self) -> Duration {
        self.now
    }

    fn timer_fires(&self) -> u64 {
        self.timer_fires
    }
}

/// The built-in MacBook Pro display used by every deterministic scenario.
pub fn default_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: glance_core::display::Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: glance_core::display::Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

/// Opens the reference driver on the built-in MacBook display.
pub fn core_driver_with_default_display() -> Box<dyn NotchDriver> {
    Box::new(CoreNotchDriver::new(vec![default_display()]))
}

/// Geometry of the built-in display, for tests that assert visible bounds.
pub fn default_geometry() -> NotchGeometry {
    NotchGeometry::from_display(&default_display())
}
