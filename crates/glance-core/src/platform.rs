use std::path::PathBuf;
use std::time::Duration;

use rune_core::machine::Attempt;

use crate::battery::BatterySnapshot;
use crate::calendar::{CalendarAuthStatus, CalendarWeekRequest, CalendarWeekSnapshot};
use crate::config::AppConfig;
use crate::display::{DisplayFullscreenState, DisplayGeometry, Rect};
use crate::drop::DropZone;
use crate::machine::NotchTab;
use crate::media::{DecodedArtwork, MediaCommand, MediaIdentity, MediaProvider, MediaTrack};
use crate::media_adapter::MediaHelperInfo;
use crate::share::{ShareAnchor, ShareFileSpec, ShareTarget};
use crate::shelf::{ShelfEntry, ThumbnailImage};

/// Timer categories scheduled by the core notch state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimerKind {
    /// Hover-to-expand delay before opening from dormant or compact pill.
    HoverEnter,
    /// Short debounce after the passive edge monitor re-arms with the cursor already inside,
    /// synthesizing a pointer entry so a parked cursor reliably opens the notch.
    SyntheticHoverEnter,
    /// Grace delay after pointer leaves the expanded notch before collapsing.
    HoverLeave,
    /// Quiet window in `WarmDormant` before parking the Metal surface in `DeepDormant`.
    DeepDormant,
    /// Short idle window in `WarmDormant` before releasing the overlay GPU device while the
    /// shell stays warm and cache-warm for the next reveal.
    GpuRelease,
    /// One-shot midnight day-rollover wake to refresh the loaded Calendar week.
    CalendarMidnightRollover,
    /// Short idle grace window after playback pauses before returning CompactPill to Dormant.
    MediaPauseIdleGrace,
    /// One-shot auto-dismiss timer for transient compact battery alert pills.
    BatteryAlertDismiss,
    /// One-shot auto-collapse at the end of a Settings "Preview" reveal.
    PreviewToggle,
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

/// User actions triggered from the native macOS menu bar status item or app shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrayAction {
    /// Toggle the notch between dormant/compact and expanded states.
    ToggleGlance,
    /// Open the Settings window on its General tab (`Cmd+,`).
    OpenSettings,
    /// Open the Settings window directly on the Memory & Performance tab.
    OpenMemoryMonitor,
    /// Toggle overlay exclusion from macOS screen recordings and screenshots.
    ToggleExcludeFromCapture,
    /// Quit Glance cleanly (`Cmd+Q`).
    Quit,
}

/// Destination tab when opening Glance's Settings window.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SettingsTab {
    #[default]
    General,
    MediaAndCalendar,
    MemoryAndPerformance,
}

/// Events entering Glance's core state machine across the `PlatformBridge` seam.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformEvent {
    /// Connected displays changed (startup snapshot or screen parameter notification).
    DisplaysChanged(Vec<DisplayGeometry>),
    /// Active/focused display changed (`NSScreen::mainScreen`), used when `auto_switch_display`
    /// falls back from an unavailable preferred display.
    ActiveDisplayChanged { display_uuid: Option<String> },
    /// Per-display full-screen Space / borderless full-screen occupancy snapshot changed.
    FullscreenStateChanged(Vec<DisplayFullscreenState>),
    /// Pointer entered the notch silhouette or top-center passive wake zone.
    PointerEnteredNotch,
    /// Pointer left the notch silhouette or top-center passive wake zone.
    PointerLeftNotch,
    /// The overlay window resigned key focus (`NSWindowDidResignKeyNotification` /
    /// `WindowEvent::Focused(false)`).
    ///
    /// Rune cancels pointer hover state when a window loses focus; if the notch is still
    /// expanded (for example, switching from Shelf back to Now), the host must re-sync the
    /// live pointer position so a stationary cursor over the notch does not trigger collapse.
    OverlayFocusLost,
    /// The passive edge monitor just re-armed; `pointer_inside` reports whether the cursor is
    /// already within the wake band (used to debounce a synthetic entry).
    PointerWakeArmed { pointer_inside: bool },
    /// A file/content drag entered the top-center notch wake zone or drop target.
    DragEnteredNotch,
    /// The active file/content drag left the notch wake zone or finished.
    DragLeftNotch,
    /// Native drop hit-testing moved the drag over the notch. `active: false` ends the drag.
    ///
    /// `zone: None` with `active: true` is the neutral drop-ready shell; explicit zones select
    /// the one destination that may highlight and accept the drop.
    DropSessionChanged {
        active: bool,
        zone: Option<DropZone>,
    },
    /// A file drop landed in `zone`; [`DropZone::Shelf`] stages and [`DropZone::AirDrop`]
    /// starts a native share.
    DropFilesDropped { zone: DropZone, paths: Vec<PathBuf> },
    /// A promised file or pasteboard image was refused before it could be staged or shared.
    /// The platform reports a short, user-facing reason; the core bounds and displays it.
    DropPayloadRejected { zone: DropZone, message: String },
    /// Primary click inside the notch silhouette.
    NotchClicked,
    /// Explicit open/collapse toggle (e.g., menu bar item or global shortcut).
    ToggleNotch,
    /// Settings "Preview" button: reveal the notch now and auto-collapse after the requested
    /// duration. The scheduled collapse is cancellable by a user hover/toggle or Settings close.
    PreviewNotch { duration_ms: u32 },
    /// Escape key pressed while the notch is expanded.
    EscapePressed,
    /// Music live activity became active (`true`) or returned to idle (`false`).
    MediaActivityChanged { active: bool },
    /// Transient battery live-activity alert became active (`true`) or finished (`false`).
    BatteryAlertChanged { active: bool },
    /// Event-driven battery telemetry snapshot streamed from macOS IOKit (`None` on desktop Macs).
    BatteryUpdated(Option<BatterySnapshot>),
    /// Event-driven macOS Low Power Mode state change (`NSProcessInfoPowerStateDidChangeNotification`).
    LowPowerModeChanged { enabled: bool },
    /// Auto-collapse close fence (e.g., AirDrop/Share sheet or context menu is open).
    SetCloseFence { fenced: bool },
    /// Explicit request to park the Metal surface and trim ephemeral caches immediately.
    ForceDeepDormant,
    /// The native Settings window became frontmost-modal (opened, or became key again after
    /// another app held the foreground). The notch is not in use while Settings is frontmost:
    /// its hover wake is suspended and its Rune GPU device is released (a live compact pill
    /// keeps drawing). The next hover or explicit reveal recreates the device.
    SettingsOpened,
    /// Settings stopped being frontmost-modal: its window closed, or it lost key to another
    /// app (the window may still be open behind). The notch wake monitor is armed again.
    SettingsClosed,
    /// A previously scheduled one-shot timer fired with its fencing [`Attempt`].
    TimerFired { kind: TimerKind, attempt: Attempt },
    /// An action dispatched from the native macOS menu bar status item (or shortcut).
    TrayAction(TrayAction),
    /// User preferences updated (e.g. from Settings); diffed and applied dynamically.
    ConfigUpdated(Box<AppConfig>),
    /// Enables or disables lazy Calendar & Reminders integration.
    SetCalendarEnabled(bool),
    /// User clicked the permission prompt to request EventKit Calendar & Reminders access.
    CalendarAccessRequested,
    /// Host OS reported updated EventKit authorization status.
    CalendarAuthChanged(CalendarAuthStatus),
    /// Fresh week Calendar & Reminders snapshot loaded off-thread.
    CalendarUpdated {
        snapshot: CalendarWeekSnapshot,
        now_epoch_secs: i64,
    },
    /// EventKit emitted `EKEventStoreChangedNotification`.
    CalendarStoreChanged,
    /// User selected a day bucket (`0` = week start) in the loaded week.
    SelectCalendarDay { index: usize },
    /// User requested the week at `week_offset` (`0` = current week, `-1` = previous week).
    SelectCalendarWeek { week_offset: i32 },
    /// User requested the current week with today selected.
    CalendarToday,
    /// User toggled a reminder's checkbox inline in the Calendar strip.
    ToggleReminder { id: String },
    /// EventKit failed to persist a reminder completion toggle; revert optimistic UI state.
    CalendarReminderSaveFailed {
        id: String,
        reverted_completed: bool,
    },
    /// User selected a specific expanded notch tab (`Home` or `Shelf`).
    SelectTab(NotchTab),
    /// Startup-validated shelf entries (files and text) loaded from `shelf.json`
    /// (zero eager thumbnails).
    ShelfItemsLoaded(Vec<ShelfEntry>),
    /// One or more text snippets were pasted into the Shelf (`Cmd+V` completion seam).
    ShelfTextsPasted { texts: Vec<String> },
    /// One or more file URLs were pasted into the Shelf (`Cmd+V` completion seam). The core
    /// creates Shelf entries and asks the macOS adapter for security-scoped bookmarks and
    /// thumbnails; the original files are never moved or deleted.
    ShelfFilesPasted { paths: Vec<PathBuf> },
    /// One clipboard image was materialized into the content-addressed drop cache. `path` is
    /// the cache file; `display_name` is the human title ("Screenshot" or "Pasted Image") that
    /// must replace the cache hash in the Shelf.
    ShelfImagePasted { path: PathBuf, display_name: String },
    /// The user pressed `Cmd+V` in Shelf keyboard mode; the platform adapter should read the
    /// general pasteboard (file URLs first, image data second, plain text as the fallback) and
    /// answer with [`Self::ShelfFilesPasted`], [`Self::ShelfImagePasted`],
    /// [`Self::ShelfTextsPasted`], or a bounded rejection.
    ShelfPasteRequested,
    /// The scoped system-wide `Cmd+V` shortcut fired. It is only live while the notch is
    /// hover-expanded; the core switches to the Shelf tab and asks for the same bounded
    /// pasteboard read, without taking keyboard focus.
    ShelfPasteHotkeyPressed,
    /// The user pressed `Cmd+C` in Shelf keyboard mode; the platform adapter should write the
    /// selected Shelf payload to the general pasteboard.
    ShelfCopyRequested,
    /// The user pressed Space in Shelf keyboard mode; the platform adapter should open the
    /// native Quick Look panel for the selected entry.
    ShelfQuickLookRequested,
    /// The native Quick Look panel closed. `resume_keys` is `true` only while Glance still owns
    /// the keyboard session (the previous app never lost focus); a close caused by the user
    /// switching apps passes `false` so the Shelf does not steal the keys back.
    ShelfQuickLookClosed { resume_keys: bool },
    /// A Shelf row was clicked/selected (enters Shelf keyboard mode in #45).
    SelectShelfItem { id: String },
    /// Mouse-down on a Shelf tile. Selects an unselected tile before its drag-out starts, but
    /// keeps an existing multi-selection when the pressed tile is already in it, as AppKit
    /// tables do, so dragging a selected tile can carry the whole selection.
    PressShelfItem { id: String },
    /// The user Cmd-clicked a Shelf row: toggle it in the ordered selection.
    ToggleShelfSelection { id: String },
    /// The user Shift-clicked a Shelf row: select the range from the anchor to this row.
    ExtendShelfSelection { id: String },
    /// The user pressed ⌫/⌦ in Shelf keyboard mode: remove every selected entry in one pass.
    RemoveShelfSelection,
    /// macOS worker finished resolving canonical path, file size, and security-scoped bookmark.
    ShelfItemPrepared {
        id: String,
        canonical_path: PathBuf,
        bookmark_b64: Option<String>,
        file_size: u64,
        is_dir: bool,
        /// Friendly, symlink-free hard link created for a pasted image's drag-out/copy.
        export_path: Option<PathBuf>,
    },
    /// A staged file was missing or invalid during background preparation and should be removed.
    ShelfItemInvalidated { id: String },
    /// Epoch-fenced async QuickLook thumbnail (`<= 96×96` RGBA8) ready for insertion.
    ShelfThumbnailReady {
        id: String,
        epoch: u64,
        thumbnail: ThumbnailImage,
    },
    /// User chose "Reveal in Finder" from a shelf item's native context menu.
    RevealShelfItem { id: String },
    /// User chose "Remove" from a shelf item's native context menu.
    RemoveShelfItem { id: String },
    /// User navigated to a different page of staged File Shelf items.
    SetShelfPage { page: usize },
    /// User invoked AirDrop or System Share for a single staged Shelf item
    /// (e.g. from its native right-click context menu).
    ShareShelfItem {
        id: String,
        target: ShareTarget,
        anchor: Option<ShareAnchor>,
    },
    /// User invoked quick AirDrop or System Share for all staged Shelf items.
    ShareStagedShelfItems {
        target: ShareTarget,
        anchor: Option<ShareAnchor>,
    },
    /// Active macOS sharing session completed (`sharingService:didShareItems:`).
    ShareCompleted { session_id: u64 },
    /// Active macOS sharing session or picker was cancelled/dismissed by the user.
    ShareCancelled { session_id: u64 },
    /// Active macOS sharing session failed (`didFailToShareItems:error:` or unavailable).
    ShareFailed { session_id: u64, reason: String },
    /// Active media metadata or playback state arrived already anchored at local receipt.
    ///
    /// Used by native providers and by receipt-aged adapter snapshots without a provider
    /// measurement instant; the position is advanced by local capture latency before
    /// dispatch. Keeps the receipt-age stale-backward guard.
    MediaPlaybackUpdated(MediaTrack),
    /// Active media metadata/state arrived with an explicit provider measurement age.
    ///
    /// `measured_age_secs` is the wall-clock age of the provider's measurement instant at
    /// receipt; `receipt_latency_secs` is the local capture-to-receipt latency. The position
    /// is not pre-advanced: the clock applies playing-time and authority rules itself.
    MediaPlaybackObserved {
        track: MediaTrack,
        measured_age_secs: f64,
        receipt_latency_secs: f64,
    },
    /// Active media session ended or player quit.
    MediaPlaybackCleared,
    /// One media provider's session ended while other sources may remain active.
    MediaSourceCleared { provider: MediaProvider },
    /// Off-thread bounded artwork decode finished for the track it was decoded for.
    ///
    /// `owner` is the track identity captured with the decode request. The core attaches the
    /// cover only while that identity is still the selected track, so a slow cover for the
    /// previous song can never be shown on the next one.
    MediaArtworkUpdated {
        owner: MediaIdentity,
        artwork: DecodedArtwork,
    },
    /// Lazy Browser & System Media helper lifecycle/status changed.
    MediaHelperStatusChanged(MediaHelperInfo),
    /// User triggered a playback transport control or seek scrubber interaction.
    MediaTransport {
        command: MediaCommand,
        now_secs: f64,
    },
    /// Host OS is about to enter system sleep (`NSWorkspaceWillSleepNotification`).
    ///
    /// `now` is a monotonic continuous-clock timestamp in seconds (advances across sleep).
    SystemWillSleep { now: f64 },
    /// Host OS woke from system sleep (`NSWorkspaceDidWakeNotification`).
    ///
    /// `now` is a monotonic continuous-clock timestamp in seconds; `wall_epoch_secs` is the
    /// Unix wall-clock timestamp in seconds for calendar day/midnight boundary checks.
    SystemDidWake { now: f64, wall_epoch_secs: i64 },
}

/// One selected Shelf payload in a single general-pasteboard write (`Cmd+C`).
///
/// Files carry their real path plus any persisted security-scoped bookmark so the adapter can
/// resolve a moved original; text snippets stay exact UTF-8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShelfClipboardItem {
    File(ShareFileSpec),
    Text(String),
}

/// Launch-time lazy-GPU policy (#120, REG-T120-2): whether Glance's Rune root app opts
/// into deferred GPU creation (`App::lazy_gpu`) at launch.
///
/// A normal launch starts dormant — the notch overlay is hidden until hover, and its
/// surface is already deferred by `release_gpu_when_hidden` — so it must make no Metal
/// device at launch: `true`. An immediate visible scene (Rune's headless tooling run,
/// which builds a shown window to render a scene right away) draws at once and must not
/// defer its prewarm: `false`. Live overlay probes (`live_e2e`, pacing/gate probes) run
/// on the normal dormant path and reach the device through `PrewarmOverlay`/`ShowOverlay`
/// on demand, so they keep the lazy launch.
pub const fn launch_lazy_gpu(immediate_visible_scene: bool) -> bool {
    !immediate_visible_scene
}

/// Commands emitted by Glance's core state machine across the `PlatformBridge` seam.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformCommand {
    /// Target the overlay at a specific macOS `CGDirectDisplayID` (`None` = primary display).
    SetOverlayDisplay { display_id: Option<u32> },
    /// Re-enumerate connected displays, active display UUID, and per-display full-screen
    /// states from the host OS (e.g. after system wake, when displays may have changed without
    /// delivering a screen-parameter notification).
    ReconcileDisplays,
    /// Resize the overlay surface in logical points.
    ResizeOverlay { width: f32, height: f32 },
    /// Configure overlay pointer hit-testing mode (`None` in Dormant eliminates 120 Hz poll).
    SetOverlayInput(OverlayInputMode),
    /// Create/warm the hidden overlay surface during the hover delay, without showing notch
    /// content. The app shows an empty transparent panel and reuses that surface for the
    /// following [`ShowOverlay`].
    PrewarmOverlay,
    /// Show/reveal the overlay surface (instant ~0.4 ms from WarmDormant, unpark from DeepDormant).
    ShowOverlay,
    /// Enter Tier 0a Warm Dormant: visually hidden compact retained surface with zero drawable
    /// callbacks and sub-5 ms reveal.
    EnterWarmDormant,
    /// Enter Tier 0b Deep Dormant: hide overlay & park/release Metal surface, panel, and GPU.
    ParkGpuSurface,
    /// Release the overlay GPU device after a short idle while staying in `WarmDormant`: hide
    /// the zero-alpha panel, drop its Rune surface/renderer/device, and keep the runtime's
    /// caches warm for the next reveal. The next hover prewarms a fresh device during the
    /// hover delay.
    ReleaseGpuSurface,
    /// Flush ephemeral artwork/thumbnail/staging caches on Deep Dormant entry or manual trim.
    TrimEphemeralCaches,
    /// Enable or disable the passive global top-edge hover & drag wake monitor.
    SetPassiveEdgeMonitor { enabled: bool },
    /// Restrict passive hover and the click-through boundary to this exact screen rect while
    /// the compact pill is shown; `None` restores the top-edge notch band.
    SetPassiveEdgeFocus(Option<Rect>),
    /// Enter the overlay's explicit keyboard mode without application activation: the
    /// nonactivating panel takes the keys (`KeyPolicy::Explicit`) and Escape reaches it.
    ///
    /// Only an explicit keyboard gesture (the Shelf tab, and Shelf item clicks) emits this;
    /// hovering, expanding, media controls and automatic reveals never do.
    RequestOverlayKeys,
    /// Leave the overlay's explicit keyboard mode and resign the panel key. The previous app
    /// was never activated, so its key window returns without a click.
    ReleaseOverlayKeys,
    /// Re-deliver the current live pointer position to the overlay view if the cursor is still
    /// inside its frame, restoring Rune's hover state after a key-window resignation without
    /// moving the OS cursor.
    ResyncOverlayPointer,
    /// Claim (`true`) or release (`false`) the temporary system-wide `Cmd+V` shortcut that
    /// belongs to a hover-expanded notch. Registration never takes keyboard focus; it only
    /// routes the chord to the Shelf while the pointer is over the open notch.
    SetShelfPasteShortcut { enabled: bool },
    /// Schedule a one-shot attempt-fenced timer (zero polling when idle).
    ScheduleTimer {
        kind: TimerKind,
        attempt: Attempt,
        delay: Duration,
    },
    /// Cancel any pending timer of `kind`.
    CancelTimer { kind: TimerKind },
    /// Immediately update live overlay capture exclusion and tray checkmark state.
    SetExcludeFromCapture { excluded: bool },
    /// Dynamically show or hide the native macOS menu bar status item without restart.
    SetMenuBarIconVisible { visible: bool },
    /// Persist updated configuration atomically to macOS Application Support.
    SaveConfig(Box<AppConfig>),
    /// Open or focus the Settings window at `tab`.
    OpenSettings { tab: SettingsTab },
    /// Terminate the application cleanly after tearing down native OS observers.
    QuitApp,
    /// Lazily check EventKit authorization status and initialize the store if already authorized.
    InitCalendar,
    /// Prompt the user for macOS EventKit Calendar & Reminders full access.
    RequestCalendarAccess,
    /// Query one week of events & due reminders off the main thread.
    ///
    /// Refreshes of a displayed navigated week carry its absolute start, so a midnight or
    /// week boundary cannot silently change which calendar week is queried.
    RefreshCalendar { week: CalendarWeekRequest },
    /// Re-read TCC authorization without instantiating or touching an `EKEventStore`.
    ///
    /// Emitted when the notch expands (or a store change is observed) while access is not
    /// granted, so a grant made in System Settings is picked up without a relaunch.
    RecheckCalendarAuth,
    /// Persist a reminder's toggled completion state in EventKit.
    SetReminderCompleted { id: String, completed: bool },
    /// Tear down EventKit store & observer when Calendar is disabled.
    ShutdownCalendar,
    /// Atomically persist staged shelf files and text to
    /// `~/Library/Application Support/Glance/shelf.json`.
    SaveShelf(Vec<ShelfEntry>),
    /// Re-check staged entries that are currently offline. The adapter answers through
    /// [`PlatformEvent::ShelfItemPrepared`] for a reachable file (clears the badge) or
    /// [`PlatformEvent::ShelfItemInvalidated`] when the file is genuinely gone.
    RevalidateShelfItems(Vec<ShelfEntry>),
    /// Read the general pasteboard for a Shelf paste: file URLs first (bounded to
    /// [`crate::shelf::SHELF_MAX_ITEMS`]), then plain UTF-8 text (bounded to
    /// [`crate::shelf::SHELF_TEXT_MAX_BYTES`]). The adapter answers with
    /// [`PlatformEvent::ShelfFilesPasted`] or [`PlatformEvent::ShelfTextsPasted`].
    ReadShelfPasteboard,
    /// Write every selected Shelf payload to the general pasteboard in one clear + write:
    /// files as real `public.file-url` + `public.url` representations (path fallback for
    /// text-only targets), text snippets as `public.utf8-plain-text` items, in selection order.
    WritePasteboardSelection { items: Vec<ShelfClipboardItem> },
    /// Open the native `QLPreviewPanel` for every selected Shelf entry, in selection order. File
    /// entries preview through their security-scoped URL; each text entry previews through its
    /// own bounded temporary `.txt`, all removed when the panel closes.
    PreviewShelfItems { entries: Vec<ShelfEntry> },
    /// Resolve canonical path, create a security-scoped `NSURL` bookmark, and kick off an
    /// epoch-fenced async QuickLook thumbnail (`<= 96×96` RGBA8) for a newly dropped file.
    PrepareShelfItem {
        id: String,
        path: PathBuf,
        epoch: u64,
        /// Human file name to expose on drag-out/copy when the entry has a friendly title
        /// (pasted images). `None` keeps the real path and file name.
        export_name: Option<String>,
    },
    /// Lazily generate an epoch-fenced `<= 96×96` QuickLook thumbnail for an existing staged item.
    RequestShelfThumbnail {
        id: String,
        path: PathBuf,
        bookmark_b64: Option<String>,
        epoch: u64,
    },
    /// Reveal a staged shelf item in Finder via `NSWorkspace::activateFileViewerSelectingURLs`.
    RevealShelfItem {
        path: PathBuf,
        bookmark_b64: Option<String>,
    },
    /// Lazily invoke macOS AirDrop (`NSSharingServiceNameSendViaAirDrop`) or System Share
    /// (`NSSharingServicePicker`) for `items`, resolving any security-scoped bookmarks and
    /// dropping all sharing handles unconditionally on completion, cancel, or error.
    ShareItems {
        session_id: u64,
        target: ShareTarget,
        items: Vec<ShareFileSpec>,
        anchor: Option<ShareAnchor>,
    },
    /// Cancel and immediately release any active macOS sharing session & security-scoped handles.
    CancelShare { session_id: u64 },
    /// Dispatch a transport action (play/pause/next/prev/seek/shuffle/repeat) to the active player.
    SendMediaCommand {
        provider: MediaProvider,
        command: MediaCommand,
    },
    /// Dynamically enable or disable opt-in universal MediaRemote tracking.
    SetUniversalMediaRemote { enabled: bool },
    /// Probe the current system now-playing item (notch opened/woke) without waiting for audio.
    ProbeMediaNowPlaying,
    /// Low-volume hover-wake diagnostic, never shown to the user. The app writes one
    /// `hover.decision` event per arm, disarm or suppression to the structured log
    /// (`Logs/Glance.log`) so a real user's hover failure leaves evidence behind.
    HoverTrace {
        /// Stable source token: `"pointer"`, `"armed"`, `"synthetic"`, `"settings"`,
        /// `"prewarm"` or `"monitor"`.
        source: &'static str,
        /// Stable decision token: `"arm"`, `"disarm"` or `"suppress"`.
        decision: &'static str,
        /// Stable cause token, e.g. `"settings-open"` or `"dismissal-fence"`.
        reason: &'static str,
    },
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
#[derive(Clone, Debug)]
pub struct FakePlatform {
    displays: Vec<DisplayGeometry>,
    commands: Vec<PlatformCommand>,
    pending_timers: Vec<(TimerKind, Attempt, Duration)>,
    overlay_visible: bool,
    gpu_parked: bool,
    surface_warm: bool,
    prewarm_requests: u32,
    passive_edge_monitor_enabled: bool,
    passive_edge_focus: Option<Rect>,
    overlay_input: OverlayInputMode,
    overlay_size: Option<(f32, f32)>,
    overlay_display_id: Option<u32>,
    display_reconcile_requests: u32,
    cache_trim_count: u32,
    exclude_from_capture: bool,
    menu_bar_icon_visible: bool,
    shelf_paste_shortcut_registered: bool,
    saved_configs: Vec<AppConfig>,
    saved_shelf_snapshots: Vec<Vec<ShelfEntry>>,
    last_opened_settings_tab: Option<SettingsTab>,
    quit_requested: bool,
}

impl Default for FakePlatform {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl FakePlatform {
    pub fn new(displays: Vec<DisplayGeometry>) -> Self {
        Self {
            displays,
            commands: Vec::new(),
            pending_timers: Vec::new(),
            overlay_visible: false,
            gpu_parked: false,
            surface_warm: false,
            prewarm_requests: 0,
            passive_edge_monitor_enabled: false,
            passive_edge_focus: None,
            overlay_input: OverlayInputMode::None,
            overlay_size: None,
            overlay_display_id: None,
            display_reconcile_requests: 0,
            cache_trim_count: 0,
            exclude_from_capture: false,
            menu_bar_icon_visible: true,
            shelf_paste_shortcut_registered: false,
            saved_configs: Vec::new(),
            saved_shelf_snapshots: Vec::new(),
            last_opened_settings_tab: None,
            quit_requested: false,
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

    /// Whether a native overlay surface exists (prewarmed or shown), even while invisible.
    pub const fn surface_warm(&self) -> bool {
        self.surface_warm
    }

    /// How many prewarm requests the machine emitted.
    pub const fn prewarm_requests(&self) -> u32 {
        self.prewarm_requests
    }

    pub const fn passive_edge_monitor_enabled(&self) -> bool {
        self.passive_edge_monitor_enabled
    }

    pub const fn passive_edge_focus(&self) -> Option<Rect> {
        self.passive_edge_focus
    }

    pub const fn overlay_input(&self) -> OverlayInputMode {
        self.overlay_input
    }

    pub const fn overlay_size(&self) -> Option<(f32, f32)> {
        self.overlay_size
    }

    pub const fn overlay_display_id(&self) -> Option<u32> {
        self.overlay_display_id
    }

    /// How many display-reconciliation requests the machine emitted (e.g. on system wake).
    pub const fn display_reconcile_requests(&self) -> u32 {
        self.display_reconcile_requests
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

    pub const fn exclude_from_capture(&self) -> bool {
        self.exclude_from_capture
    }

    pub const fn menu_bar_icon_visible(&self) -> bool {
        self.menu_bar_icon_visible
    }

    /// Whether the fake backend currently holds the scoped `Cmd+V` registration.
    pub const fn shelf_paste_shortcut_registered(&self) -> bool {
        self.shelf_paste_shortcut_registered
    }

    pub fn saved_configs(&self) -> &[AppConfig] {
        &self.saved_configs
    }

    pub fn saved_shelf_snapshots(&self) -> &[Vec<ShelfEntry>] {
        &self.saved_shelf_snapshots
    }

    pub const fn last_opened_settings_tab(&self) -> Option<SettingsTab> {
        self.last_opened_settings_tab
    }

    pub const fn quit_requested(&self) -> bool {
        self.quit_requested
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
            PlatformCommand::PrewarmOverlay => {
                // The surface exists but no notch content is shown yet.
                self.prewarm_requests = self.prewarm_requests.saturating_add(1);
                self.gpu_parked = false;
                self.surface_warm = true;
            }
            PlatformCommand::ShowOverlay => {
                self.overlay_visible = true;
                self.gpu_parked = false;
                self.surface_warm = true;
            }
            PlatformCommand::EnterWarmDormant => {
                self.overlay_visible = false;
                self.gpu_parked = false;
                self.surface_warm = true;
            }
            PlatformCommand::ParkGpuSurface => {
                self.overlay_visible = false;
                self.gpu_parked = true;
                self.surface_warm = false;
            }
            PlatformCommand::ReleaseGpuSurface => {
                self.overlay_visible = false;
                self.gpu_parked = true;
                self.surface_warm = false;
            }
            PlatformCommand::TrimEphemeralCaches => {
                self.cache_trim_count = self.cache_trim_count.saturating_add(1);
            }
            PlatformCommand::SetPassiveEdgeMonitor { enabled } => {
                self.passive_edge_monitor_enabled = *enabled;
            }
            PlatformCommand::SetPassiveEdgeFocus(focus) => {
                self.passive_edge_focus = *focus;
            }
            PlatformCommand::SetExcludeFromCapture { excluded } => {
                self.exclude_from_capture = *excluded;
            }
            PlatformCommand::SetMenuBarIconVisible { visible } => {
                self.menu_bar_icon_visible = *visible;
            }
            PlatformCommand::SetShelfPasteShortcut { enabled } => {
                self.shelf_paste_shortcut_registered = *enabled;
            }
            PlatformCommand::SaveConfig(cfg) => {
                self.saved_configs.push((**cfg).clone());
            }
            PlatformCommand::SaveShelf(items) => {
                self.saved_shelf_snapshots.push(items.clone());
            }
            PlatformCommand::OpenSettings { tab } => {
                self.last_opened_settings_tab = Some(*tab);
            }
            PlatformCommand::QuitApp => {
                self.quit_requested = true;
            }
            PlatformCommand::SetOverlayDisplay { display_id } => {
                self.overlay_display_id = *display_id;
            }
            PlatformCommand::ReconcileDisplays => {
                self.display_reconcile_requests = self.display_reconcile_requests.saturating_add(1);
            }
            PlatformCommand::RequestOverlayKeys
            | PlatformCommand::ReleaseOverlayKeys
            | PlatformCommand::ResyncOverlayPointer
            | PlatformCommand::ReadShelfPasteboard
            | PlatformCommand::WritePasteboardSelection { .. }
            | PlatformCommand::PreviewShelfItems { .. }
            | PlatformCommand::InitCalendar
            | PlatformCommand::RequestCalendarAccess
            | PlatformCommand::RefreshCalendar { .. }
            | PlatformCommand::RecheckCalendarAuth
            | PlatformCommand::SetReminderCompleted { .. }
            | PlatformCommand::ShutdownCalendar
            | PlatformCommand::PrepareShelfItem { .. }
            | PlatformCommand::RequestShelfThumbnail { .. }
            | PlatformCommand::RevalidateShelfItems(_)
            | PlatformCommand::RevealShelfItem { .. }
            | PlatformCommand::ShareItems { .. }
            | PlatformCommand::CancelShare { .. }
            | PlatformCommand::SendMediaCommand { .. }
            | PlatformCommand::SetUniversalMediaRemote { .. }
            | PlatformCommand::ProbeMediaNowPlaying
            | PlatformCommand::HoverTrace { .. } => {}
        }
        self.commands.push(command);
    }
}
