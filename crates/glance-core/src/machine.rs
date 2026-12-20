use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::battery::{AlertDeadline, BatterySnapshot, BatteryState};
use crate::calendar::{CalendarAuthStatus, CalendarState, CalendarWeekRequest};
use crate::clock::CoreTime;
use crate::config::{AppConfig, CompactPillLayout};
use crate::diag::Level;
use crate::display::{
    DisplayFullscreenState, DisplayGeometry, DisplaySelection, DisplayWorld, NotchDimensions,
    NotchGeometry, Rect, should_auto_hide_for_fullscreen,
};
use crate::drop::{DropLayout, DropState, DropTarget, DropZone};
use crate::effect::Effects;
use crate::media::{
    DecodedArtwork, MediaCommand, MediaIdentity, MediaProvider, MediaState, MediaTrack,
    PauseGraceAction, PlaybackState,
};
use crate::platform::{
    OverlayInputMode, PlatformBridge, PlatformCommand, PlatformEvent, SettingsTab,
    ShelfClipboardItem, TimerKind, TrayAction,
};
use crate::settings_registry::SettingId;
use crate::share::{ShareAnchor, ShareFileSpec, ShareState, ShareTarget};
use crate::shelf::ShelfState;
use crate::wake::PowerLifecycle;
pub use crate::wake::{ResyncReason, WakeResyncOutcome};

/// High-level lifecycle and visual tier of the Glance notch shell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NotchPhase {
    /// Tier 0a: Hidden compact retained surface (`alpha = 0`, zero drawable callbacks,
    /// zero 120 Hz pointer polling, sub-5 ms instant reveal).
    #[default]
    WarmDormant,
    /// Tier 0b: Metal surface parked and ephemeral caches trimmed after the quiet timeout.
    DeepDormant,
    /// Tier 1: Compact live-activity pill flanking the closed notch (Music or Battery).
    CompactPill,
    /// Tier 2: Full expanded notch hosting Home or Shelf content.
    ExpandedNotch,
}

impl NotchPhase {
    pub const fn is_dormant(self) -> bool {
        matches!(self, Self::WarmDormant | Self::DeepDormant)
    }

    pub const fn is_visible(self) -> bool {
        matches!(self, Self::CompactPill | Self::ExpandedNotch)
    }

    pub const fn is_expanded(self) -> bool {
        matches!(self, Self::ExpandedNotch)
    }

    /// Stable snake_case diagnostic label for structured logs.
    pub const fn label(self) -> &'static str {
        match self {
            Self::WarmDormant => "warm_dormant",
            Self::DeepDormant => "deep_dormant",
            Self::CompactPill => "compact_pill",
            Self::ExpandedNotch => "expanded_notch",
        }
    }
}

/// Active content tab when the notch is expanded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotchTab {
    #[default]
    Home,
    Shelf,
}

/// Explicit resource tier of the overlay GPU surface.
///
/// The three states replace the former pair of hidden booleans (`gpu_released` and
/// `prewarmed_surface`), whose fourth combination (`released && prewarmed`) was unrepresentable
/// in reality yet legal in the type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SurfaceState {
    /// The GPU surface/device is parked or released; nothing can draw until a prewarm/show.
    Released,
    /// A hidden surface was created during the reveal delay and is waiting for its show.
    Prewarmed,
    /// The surface exists and belongs to the live notch shell (warm, pill or expanded).
    Live,
}

impl SurfaceState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Released => "released",
            Self::Prewarmed => "prewarmed",
            Self::Live => "live",
        }
    }
}

/// Independent reasons the notch is currently held revealed.
///
/// A set replaces the former overloaded `hovered` boolean and the ad-hoc close-fence flag:
/// pointer presence, drag/drop, staged paste/drop confirmation, a close fence, an active share,
/// a temporary preview and an explicit open can hold the notch without pretending to be each
/// other. Only [`Self::POINTER`] owns the scoped `Cmd+V` shortcut.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct RevealHolds(u8);

impl RevealHolds {
    pub const NONE: Self = Self(0);
    /// Real pointer presence accepted as a reveal cause (real entry or synthetic pointer wake).
    pub const POINTER: Self = Self(1 << 0);
    /// An active drag/drop session.
    pub const DROP: Self = Self(1 << 1);
    /// A Shelf-revealing paste, staged drop or rejection awaiting confirmation.
    pub const STAGED_CONFIRMATION: Self = Self(1 << 2);
    /// A native close fence (context menu / popup) suppressing auto-collapse.
    pub const CLOSE_FENCE: Self = Self(1 << 3);
    /// An active share session (AirDrop picker/sheet).
    pub const SHARE_ACTIVE: Self = Self(1 << 4);
    /// A temporary Settings Preview reveal owned by its one-shot deadline.
    pub const PREVIEW: Self = Self(1 << 5);
    /// An explicit tray/keyboard open with no pointer hover.
    pub const EXPLICIT_OPEN: Self = Self(1 << 6);
    pub const ALL: Self = Self(0b0111_1111);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub const fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

impl std::fmt::Debug for RevealHolds {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            return formatter.write_str("RevealHolds(NONE)");
        }
        formatter.write_str("RevealHolds(")?;
        let entries = [
            (Self::POINTER, "POINTER"),
            (Self::DROP, "DROP"),
            (Self::STAGED_CONFIRMATION, "STAGED_CONFIRMATION"),
            (Self::CLOSE_FENCE, "CLOSE_FENCE"),
            (Self::SHARE_ACTIVE, "SHARE_ACTIVE"),
            (Self::PREVIEW, "PREVIEW"),
            (Self::EXPLICIT_OPEN, "EXPLICIT_OPEN"),
        ];
        let mut first = true;
        for (bit, label) in entries {
            if self.contains(bit) {
                if !first {
                    formatter.write_str(" | ")?;
                }
                formatter.write_str(label)?;
                first = false;
            }
        }
        if !first {
            formatter.write_str(")")?;
        }
        Ok(())
    }
}

/// Explicit dismissal fence, separate from [`RevealHolds`].
///
/// A deliberate dismissal (Escape, explicit toggle-close, Preview deadline) only fences a
/// pointer that is actually parked on the notch; a real pointer leave, an outside re-arm or a
/// real entry clears it, while a parked-cursor `PointerWakeArmed` must not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DismissalFence {
    #[default]
    None,
    /// The pointer was on the notch when it was dismissed; only a real pointer edge or an
    /// outside re-arm releases it.
    UntilPointerLeaves,
}

impl DismissalFence {
    pub const fn is_active(self) -> bool {
        matches!(self, Self::UntilPointerLeaves)
    }
}

/// Pointer presence in the notch/wake band coupled with its dismissal fence.
///
/// `Fenced` can only exist while the pointer is inside, so the illegal `dismissed && !inside`
/// combination that caused REG-025/REG-T125-2 is not representable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PointerPresence {
    #[default]
    Outside,
    Inside,
    Fenced,
}

/// Configurable interaction and dormancy timings for the notch shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotchConfig {
    /// Delay before hovering the closed/dormant notch triggers expansion.
    pub hover_delay: Duration,
    /// Grace period after the pointer leaves the expanded notch before collapsing.
    pub leave_delay: Duration,
    /// Quiet period in `WarmDormant` before parking the Metal surface in `DeepDormant`.
    pub deep_dormant_timeout: Duration,
    /// Whether a passive-monitor re-arm may synthesize a hover while any app is full screen on
    /// the active display. Full-screen auto-hide always hides the *automatic* compact pill; this
    /// switch only governs the parked-cursor convenience wake. A real pointer crossing opens the
    /// notch in either policy, because that is a deliberate user gesture, not automatic noise.
    pub hover_wake_in_fullscreen: bool,
}

impl Default for NotchConfig {
    fn default() -> Self {
        Self {
            hover_delay: Duration::from_millis(100),
            leave_delay: Duration::from_millis(300),
            deep_dormant_timeout: Duration::from_secs(60),
            hover_wake_in_fullscreen: true,
        }
    }
}

/// Debounce before a re-armed passive edge monitor synthesizes a pointer entry when the
/// cursor is already within the wake band.
pub const SYNTHETIC_HOVER_DEBOUNCE: Duration = Duration::from_millis(120);

/// How long the closed shell stays warm before releasing its Rune GPU device.
///
/// The first three seconds absorb the common quick re-hover; after that the shell keeps its
/// phase and caches but not its device, and the next hover prewarms a fresh one during the
/// existing hover delay. The event loop owns the deadline (a Rune timer): no thread or polling
/// timer is added.
pub const GPU_RELEASE_DELAY: Duration = Duration::from_secs(3);

/// One hover-wake diagnostic line. Stable tokens only; the app formats and appends the line.
fn hover_trace(
    source: &'static str,
    decision: &'static str,
    reason: &'static str,
) -> PlatformCommand {
    PlatformCommand::HoverTrace {
        source,
        decision,
        reason,
    }
}

/// The single core-owned table of absolute one-shot deadlines, keyed by [`TimerKind`].
///
/// There is exactly one slot per kind. Arming a slot replaces its due instant; cancelling clears
/// it. A late poll can only observe the current slot, so cancelling and re-arming makes a stale
/// earlier firing unrepresentable without any generation token.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeadlineTable {
    slots: [Option<CoreTime>; TimerKind::COUNT],
}

impl DeadlineTable {
    /// Arms or replaces the deadline for `kind`.
    pub(crate) fn arm(&mut self, kind: TimerKind, at: CoreTime) {
        self.slots[kind.index()] = Some(at);
    }

    /// Cancels the deadline for `kind`; returns whether one was armed.
    pub(crate) fn cancel(&mut self, kind: TimerKind) -> bool {
        self.slots[kind.index()].take().is_some()
    }

    /// The due instant for `kind`, if armed.
    pub const fn deadline(&self, kind: TimerKind) -> Option<CoreTime> {
        self.slots[kind.index()]
    }

    /// Whether `kind` currently has an armed deadline.
    pub const fn is_armed(&self, kind: TimerKind) -> bool {
        self.slots[kind.index()].is_some()
    }

    /// Whether no deadline is armed.
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    /// Number of armed deadlines.
    pub fn len(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    /// Clears every armed deadline.
    pub(crate) fn clear(&mut self) {
        self.slots = [None; TimerKind::COUNT];
    }

    /// The earliest armed deadline instant, if any.
    pub fn next(&self) -> Option<CoreTime> {
        self.slots.iter().flatten().copied().min()
    }

    /// Iterates every armed `(kind, due)` pair in stable kind order.
    pub fn iter(&self) -> impl Iterator<Item = (TimerKind, CoreTime)> + '_ {
        TimerKind::ALL
            .into_iter()
            .filter_map(|kind| self.deadline(kind).map(|due| (kind, due)))
    }

    /// The earliest deadline due at or before `now`, with a stable kind tie-break.
    pub(crate) fn next_due(&self, now: CoreTime) -> Option<(TimerKind, CoreTime)> {
        let mut best: Option<(usize, CoreTime)> = None;
        for kind in TimerKind::ALL {
            let Some(due) = self.deadline(kind) else {
                continue;
            };
            if due > now {
                continue;
            }
            let index = kind.index();
            let replace = match best {
                None => true,
                Some((best_index, best_due)) => {
                    due < best_due || (due == best_due && index < best_index)
                }
            };
            if replace {
                best = Some((index, due));
            }
        }
        best.map(|(index, due)| (TimerKind::ALL[index], due))
    }
}

/// How a Shelf row click changes the ephemeral multi-selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShelfClick {
    /// Plain click: replace the selection with the clicked entry.
    Replace,
    /// Mouse-down on a tile: select it unless it is already part of the selection, so a drag
    /// that begins on a selected tile keeps the whole selection.
    Press,
    /// Cmd-click: toggle the clicked entry and move the anchor there.
    Toggle,
    /// Shift-click: select the range from the anchor to the clicked entry.
    Extend,
}

/// Pure, allocation-minimal state machine driving the two-stage Tier 0 Dormant and
/// expanded notch lifecycle.
///
/// Every one-shot deadline lives in one [`DeadlineTable`] of absolute [`CoreTime`] instants.
/// The machine advances only through [`Self::step`] and [`Self::poll_deadlines`], both taking
/// the injected current time; zero deadlines remain armed while resting in `DeepDormant`,
/// `CompactPill`, or `ExpandedNotch` (except the explicit live-activity/preview deadlines that
/// belong to those states).
#[derive(Clone, Debug)]
pub struct NotchMachine {
    config: NotchConfig,
    app_config: AppConfig,
    phase: NotchPhase,
    active_tab: NotchTab,
    /// Explicit reveal holds (pointer, drop, staged confirmation, close fence, share, preview,
    /// explicit open). Shared-active/drop/preview bits are projected from their owning state in
    /// [`Self::reveal_holds`] so they can never desync.
    holds: RevealHolds,
    /// Pointer presence in the notch/wake band and its dismissal fence.
    pointer: PointerPresence,
    drop: DropState,
    /// An AirDrop-zone drop that arrived before the expanded overlay existed; shared as soon
    /// as `expand` has queued the resize/show commands.
    pending_airdrop_drop: Option<Vec<std::path::PathBuf>>,
    /// Explicit GPU surface tier (released / prewarmed / live).
    surface_state: SurfaceState,
    media_active: bool,
    display_suspended: bool,
    /// Single owner of connected displays, the active/target display, focused-display UUID
    /// and per-display full-screen states.
    display_world: DisplayWorld,
    geometry: NotchGeometry,
    /// All nine one-shot deadlines owned by the core, keyed by [`TimerKind`].
    deadlines: DeadlineTable,
    /// Injection instant of the transition currently being applied; used only to derive
    /// absolute deadline instants from durations inside that transition.
    now: CoreTime,
    /// Number of deadlines fired by [`Self::poll_deadlines`] (wake evidence).
    deadline_fires: u64,
    /// The native Settings window is open. The notch hover wake is suspended and the overlay
    /// device is released unless a live compact pill is drawing.
    settings_open: bool,
    calendar: CalendarState,
    media: MediaState,
    battery: BatteryState,
    shelf: ShelfState,
    share: ShareState,
    /// Whether the scoped `Cmd+V` shortcut is currently registered for a hover-expanded notch.
    shelf_paste_shortcut_registered: bool,
    /// System sleep/wake lifecycle state and wake-resync deduplication.
    power: PowerLifecycle,
}

impl NotchMachine {
    pub fn new(config: NotchConfig) -> Self {
        Self::with_geometry(config, NotchGeometry::fallback())
    }

    pub fn with_geometry(config: NotchConfig, geometry: NotchGeometry) -> Self {
        let app_config = AppConfig {
            hover_delay_ms: u64::try_from(config.hover_delay.as_millis()).unwrap_or(u64::MAX),
            leave_delay_ms: u64::try_from(config.leave_delay.as_millis()).unwrap_or(u64::MAX),
            deep_dormant_secs: config.deep_dormant_timeout.as_secs(),
            ..AppConfig::default()
        };
        let mut machine = Self::from_app_config(app_config, geometry);
        machine.config = config;
        machine
    }

    pub fn from_app_config(app_config: AppConfig, geometry: NotchGeometry) -> Self {
        let config = app_config.notch_config();
        let calendar = if app_config.calendar_enabled {
            CalendarState::enabled_lazy()
        } else {
            CalendarState::disabled()
        };
        let media = MediaState::new(app_config.universal_media_remote);
        Self {
            config,
            app_config,
            phase: NotchPhase::WarmDormant,
            active_tab: NotchTab::Home,
            holds: RevealHolds::NONE,
            pointer: PointerPresence::Outside,
            drop: DropState::new(),
            pending_airdrop_drop: None,
            surface_state: SurfaceState::Live,
            media_active: false,
            display_suspended: false,
            display_world: DisplayWorld::new(),
            geometry,
            deadlines: DeadlineTable::default(),
            now: CoreTime::ZERO,
            deadline_fires: 0,
            settings_open: false,
            calendar,
            media,
            battery: BatteryState::default(),
            shelf: ShelfState::new(),
            share: ShareState::new(),
            shelf_paste_shortcut_registered: false,
            power: PowerLifecycle::default(),
        }
    }

    pub const fn config(&self) -> NotchConfig {
        self.config
    }

    /// Sets runtime interaction/dormancy timings directly (e.g. startup env overrides)
    /// without mutating persisted [`AppConfig`] preferences.
    pub fn set_config(&mut self, config: NotchConfig) {
        self.config = config;
    }

    pub const fn app_config(&self) -> &AppConfig {
        &self.app_config
    }

    /// Updates timings and reschedules an active `DeepDormant` countdown if the timeout changed.
    pub fn update_config(
        &mut self,
        config: NotchConfig,
        now: CoreTime,
    ) -> Effects<PlatformCommand> {
        self.now = now;
        let prev_timeout = self.config.deep_dormant_timeout;
        self.config = config;
        self.reschedule_deep_dormant_if_needed(prev_timeout)
    }

    fn reschedule_deep_dormant_if_needed(
        &mut self,
        prev_timeout: Duration,
    ) -> Effects<PlatformCommand> {
        if self.phase == NotchPhase::WarmDormant
            && self.deadlines.is_armed(TimerKind::DeepDormant)
            && self.config.deep_dormant_timeout != prev_timeout
        {
            let mut effects = self.cancel_deep_dormant();
            if self.config.deep_dormant_timeout.is_zero() {
                effects.extend(self.enter_deep_dormant(false));
            } else {
                effects.extend(self.arm_deep_dormant());
            }
            effects
        } else {
            Effects::none()
        }
    }

    pub const fn phase(&self) -> NotchPhase {
        self.phase
    }

    pub const fn active_tab(&self) -> NotchTab {
        self.active_tab
    }

    pub fn set_active_tab(&mut self, tab: NotchTab) {
        self.active_tab = tab;
    }

    pub const fn is_dormant(&self) -> bool {
        self.phase.is_dormant()
    }

    pub const fn is_warm_dormant(&self) -> bool {
        matches!(self.phase, NotchPhase::WarmDormant)
    }

    pub const fn is_deep_dormant(&self) -> bool {
        matches!(self.phase, NotchPhase::DeepDormant)
    }

    pub const fn is_compact_pill(&self) -> bool {
        matches!(self.phase, NotchPhase::CompactPill)
    }

    pub const fn is_expanded(&self) -> bool {
        self.phase.is_expanded()
    }

    pub const fn is_visible(&self) -> bool {
        self.phase.is_visible()
    }

    /// Whether any pointer/staged reveal hold currently keeps the notch open.
    ///
    /// Compatibility accessor for the former overloaded `hovered` flag; new code should read
    /// [`Self::reveal_holds`] and name the specific cause it cares about.
    pub const fn is_hovered(&self) -> bool {
        self.reveal_holds()
            .intersects(RevealHolds::POINTER.union(RevealHolds::STAGED_CONFIRMATION))
    }

    /// The complete explicit set of reasons holding the notch revealed right now.
    pub const fn reveal_holds(&self) -> RevealHolds {
        let mut holds = self.holds;
        if self.drop.is_active() {
            holds.insert(RevealHolds::DROP);
        }
        if self.share.is_active() {
            holds.insert(RevealHolds::SHARE_ACTIVE);
        }
        if self.deadlines.is_armed(TimerKind::PreviewToggle) {
            holds.insert(RevealHolds::PREVIEW);
        }
        holds
    }

    /// Actual pointer presence in the notch/pill band, independent of the hover delay.
    pub const fn is_pointer_inside(&self) -> bool {
        matches!(
            self.pointer,
            PointerPresence::Inside | PointerPresence::Fenced
        )
    }

    /// The explicit dismissal fence (separate from [`Self::reveal_holds`]).
    pub const fn dismissal_fence(&self) -> DismissalFence {
        match self.pointer {
            PointerPresence::Fenced => DismissalFence::UntilPointerLeaves,
            PointerPresence::Outside | PointerPresence::Inside => DismissalFence::None,
        }
    }

    pub const fn has_dismissal_fence(&self) -> bool {
        self.dismissal_fence().is_active()
    }

    /// The explicit overlay GPU surface tier.
    pub const fn surface_state(&self) -> SurfaceState {
        self.surface_state
    }

    /// Whether the native Settings window is open (hover wake suspended, device released).
    pub const fn settings_open(&self) -> bool {
        self.settings_open
    }

    pub const fn is_dragging(&self) -> bool {
        self.drop.is_active()
    }

    /// The single drop truth: active drag + explicit zone under the pointer.
    pub const fn drop(&self) -> &DropState {
        &self.drop
    }

    /// Directly configures the drop target for deterministic headless `--scene` snapshots.
    pub fn set_drop_for_scene(&mut self, target: DropTarget) {
        self.drop.apply(target);
    }

    /// Directly shows a rejected payload outcome in deterministic headless scenes.
    pub fn set_drop_rejection_for_scene(&mut self, zone: DropZone, message: &str) {
        self.drop.reject(zone, message);
    }

    pub const fn has_live_activity(&self) -> bool {
        self.media_active || self.battery.has_active_alert()
    }

    pub const fn is_media_active(&self) -> bool {
        self.media_active
    }

    pub const fn is_close_fenced(&self) -> bool {
        self.reveal_holds()
            .intersects(RevealHolds::CLOSE_FENCE.union(RevealHolds::SHARE_ACTIVE))
    }

    /// Whether a hidden surface was prewarmed and is waiting for the hover delay to expire.
    pub const fn has_prewarmed_surface(&self) -> bool {
        matches!(self.surface_state, SurfaceState::Prewarmed)
    }

    /// Whether the overlay GPU surface is currently released/parked.
    pub const fn is_gpu_released(&self) -> bool {
        matches!(self.surface_state, SurfaceState::Released)
    }

    /// Whether the machine last observed `SystemWillSleep` without a subsequent wake yet.
    pub const fn is_system_asleep(&self) -> bool {
        self.power.is_asleep()
    }

    /// Number of non-deduplicated wake resyncs completed in this session.
    pub const fn wake_resync_count(&self) -> u64 {
        self.power.wake_resync_count()
    }

    /// Outcome of the most recent wake resync (including deduplicated wakes), if any.
    pub const fn last_wake_resync(&self) -> Option<WakeResyncOutcome> {
        self.power.last_outcome()
    }

    /// Whether the scoped `Cmd+V` shortcut is claimed for the hover-expanded notch.
    pub const fn is_shelf_paste_shortcut_registered(&self) -> bool {
        self.shelf_paste_shortcut_registered
    }

    /// Whether any core-owned deadline is armed.
    pub fn has_pending_timers(&self) -> bool {
        !self.deadlines.is_empty()
    }

    /// The earliest armed deadline, if any.
    pub fn next_deadline(&self) -> Option<CoreTime> {
        self.deadlines.next()
    }

    /// The armed deadline instant for `kind`, if any.
    pub const fn deadline(&self, kind: TimerKind) -> Option<CoreTime> {
        self.deadlines.deadline(kind)
    }

    /// The core-owned deadline table.
    pub const fn deadlines(&self) -> &DeadlineTable {
        &self.deadlines
    }

    /// Number of one-shot deadlines fired through [`Self::poll_deadlines`].
    pub const fn deadline_fires(&self) -> u64 {
        self.deadline_fires
    }

    pub const fn calendar(&self) -> &CalendarState {
        &self.calendar
    }

    pub fn calendar_mut(&mut self) -> &mut CalendarState {
        &mut self.calendar
    }

    pub const fn media(&self) -> &MediaState {
        &self.media
    }

    pub fn media_mut(&mut self) -> &mut MediaState {
        &mut self.media
    }

    pub const fn battery(&self) -> &BatteryState {
        &self.battery
    }

    pub fn battery_mut(&mut self) -> &mut BatteryState {
        &mut self.battery
    }

    pub const fn shelf(&self) -> &ShelfState {
        &self.shelf
    }

    pub fn shelf_mut(&mut self) -> &mut ShelfState {
        &mut self.shelf
    }

    pub const fn share(&self) -> &ShareState {
        &self.share
    }

    pub fn share_mut(&mut self) -> &mut ShareState {
        &mut self.share
    }

    pub const fn geometry(&self) -> NotchGeometry {
        self.geometry
    }

    pub fn active_display(&self) -> Option<&DisplayGeometry> {
        self.display_world.active_display()
    }

    pub fn connected_displays(&self) -> &[DisplayGeometry] {
        self.display_world.displays()
    }

    pub const fn is_display_suspended(&self) -> bool {
        self.display_suspended
    }

    pub fn fullscreen_states(&self) -> &[DisplayFullscreenState] {
        self.display_world.fullscreen_states()
    }

    /// The single display-state owner for snapshots and ownership inventory.
    pub const fn display_world(&self) -> &DisplayWorld {
        &self.display_world
    }

    pub fn is_active_display_fullscreen(&self) -> bool {
        self.display_world.is_target_fullscreen()
    }

    pub fn is_fullscreen_auto_hidden(&self) -> bool {
        should_auto_hide_for_fullscreen(
            self.app_config.fullscreen_auto_hide,
            self.display_world.active_display().map(|d| d.uuid.as_str()),
            self.display_world.fullscreen_states(),
            self.now_playing_bundle_id(),
        )
    }

    /// One invariant: a user hover may reveal the notch exactly while Settings is not
    /// frontmost-modal and the active display is available.
    ///
    /// Full-screen auto-hide is deliberately not part of this predicate: it suppresses only the
    /// *automatic* live-activity pill ([`Self::should_show_compact_pill`]). A deliberate hover is
    /// always a user gesture and must still open.
    pub fn hover_wake_allowed(&self) -> bool {
        !self.settings_open && !self.display_suspended
    }

    /// Why [`Self::hover_wake_allowed`] is false, as a stable token for the hover trace.
    pub fn hover_wake_block_reason(&self) -> Option<&'static str> {
        if self.settings_open {
            Some("settings-open")
        } else if self.display_suspended {
            Some("display-suspended")
        } else {
            None
        }
    }

    /// Whether a parked-cursor monitor re-arm may synthesize a hover. Full-screen auto-hide
    /// keeps the notch quiet under a stationary cursor unless the policy opts back in; a real
    /// pointer crossing is unaffected and always opens.
    fn synthetic_hover_allowed(&self) -> bool {
        self.hover_wake_allowed()
            && (self.config.hover_wake_in_fullscreen || !self.is_fullscreen_auto_hidden())
    }

    fn now_playing_bundle_id(&self) -> Option<&str> {
        if !self.media_active {
            return None;
        }
        self.media
            .track()
            .and_then(|track| track.resolved_bundle_id())
    }

    /// Whether the compact music layout may produce an automatic pill at all.
    ///
    /// `None` suppresses only the music pill. A battery alert is a separate live activity and
    /// still wakes `CompactPill` normally.
    pub fn automatic_music_pill_enabled(&self) -> bool {
        self.app_config.compact_pill_layout != CompactPillLayout::None
    }

    pub fn should_show_compact_pill(&self) -> bool {
        let music = self.media_active && self.automatic_music_pill_enabled();
        (music || self.battery.has_active_alert())
            && !self.display_suspended
            && !self.is_fullscreen_auto_hidden()
    }

    pub const fn dimensions(&self) -> NotchDimensions {
        match self.phase {
            NotchPhase::WarmDormant | NotchPhase::DeepDormant => {
                NotchDimensions::closed(self.geometry)
            }
            NotchPhase::CompactPill => {
                if self.battery.has_active_alert() {
                    NotchDimensions::compact_battery_pill(self.geometry)
                } else {
                    NotchDimensions::compact_pill_for_layout(
                        self.geometry,
                        self.app_config.compact_pill_layout,
                    )
                }
            }
            NotchPhase::ExpandedNotch => NotchDimensions::expanded(),
        }
    }

    const fn compact_pill_canvas_size(&self) -> (f32, f32) {
        if self.battery.has_active_alert() {
            NotchDimensions::compact_battery_pill_canvas_size()
        } else {
            NotchDimensions::compact_pill_canvas_size()
        }
    }

    /// Emits initial Tier 0 Dormant (or `CompactPill` if live activity is already active)
    /// commands when starting a live session.
    pub fn start_dormant(&mut self, now: CoreTime) -> Effects<PlatformCommand> {
        self.now = now;
        if self.display_suspended {
            self.enter_suspended()
        } else if self.should_show_compact_pill() {
            self.enter_compact_pill()
        } else {
            self.enter_warm_dormant()
        }
    }

    /// Directly forces phase for deterministic headless scenes (`--scene`), clearing any
    /// in-flight timers cleanly.
    pub fn set_phase_for_scene(&mut self, phase: NotchPhase) {
        self.phase = phase;
        self.holds = RevealHolds::NONE;
        self.pointer = PointerPresence::Outside;
        self.shelf_paste_shortcut_registered = false;
        self.drop.clear();
        self.pending_airdrop_drop = None;
        self.settings_open = false;
        self.share.set_for_scene(None, None);
        self.display_suspended = false;
        self.display_world.apply_fullscreen_states(Vec::new());
        self.media_active = matches!(phase, NotchPhase::CompactPill);
        let _ = self.battery.dismiss_alert();
        self.deadlines.clear();
        self.surface_state = if matches!(phase, NotchPhase::DeepDormant) {
            SurfaceState::Released
        } else {
            SurfaceState::Live
        };
    }

    /// Directly configures battery scene state and clears its deadline slot.
    pub fn set_battery_for_scene(
        &mut self,
        snapshot: Option<BatterySnapshot>,
        alert: Option<crate::battery::BatteryAlertKind>,
    ) {
        self.battery.set_for_scene(snapshot, alert);
        self.deadlines.cancel(TimerKind::BatteryAlertDismiss);
    }

    /// Directly configures calendar scene state and clears its deadline slot.
    pub fn set_calendar_for_scene(
        &mut self,
        auth_status: CalendarAuthStatus,
        snapshot: Option<crate::calendar::CalendarWeekSnapshot>,
        now_epoch_secs: i64,
    ) {
        self.calendar
            .set_for_scene(auth_status, snapshot, now_epoch_secs);
        self.deadlines.cancel(TimerKind::CalendarMidnightRollover);
    }

    /// Directly configures media scene state and clears its deadline slot.
    pub fn set_media_for_scene(
        &mut self,
        track: Option<MediaTrack>,
        artwork: Option<DecodedArtwork>,
        now_secs: f64,
    ) {
        self.media.set_for_scene(track, artwork, now_secs);
        self.deadlines.cancel(TimerKind::MediaPauseIdleGrace);
    }

    /// Applies one [`PlatformEvent`] at the injected `now` and returns the ordered inline
    /// [`Effects`] to execute.
    ///
    /// Every path goes through [`Self::enforce_hover_wake`] so the one hover invariant cannot be
    /// bypassed by an individual transition.
    pub fn step(&mut self, event: PlatformEvent, now: CoreTime) -> Effects<PlatformCommand> {
        self.now = now;
        #[cfg(debug_assertions)]
        let event_debug = format!("{event:?}");
        let effects = self.dispatch_event(event);
        // `PointerPresence::Fenced` only exists while the pointer is inside, so the old
        // `dismissed && !pointer_inside` impossibility is now structural; this still checks the
        // hold/surface invariants after every transition (03-F1, 03-F4). The check and the
        // formatted event are debug-only, so release builds never touch `event` after dispatch.
        #[cfg(debug_assertions)]
        debug_assert!(
            self.check_state_invariants().is_ok(),
            "state invariant violated after {event_debug}: {:?}",
            self.check_state_invariants()
        );
        self.enforce_hover_wake(effects)
    }

    /// Fires every armed deadline due at or before `now` in chronological order.
    ///
    /// Each slot is cleared before its transition runs, so a handler that re-arms the same
    /// deadline schedules a fresh future instant and a cancelled slot can never fire late.
    pub fn poll_deadlines(&mut self, now: CoreTime) -> Effects<PlatformCommand> {
        self.now = now;
        let mut all = Effects::none();
        let mut fired = 0u32;
        while let Some((kind, _due)) = self.deadlines.next_due(now) {
            self.deadlines.cancel(kind);
            self.deadline_fires = self.deadline_fires.saturating_add(1);
            let effects = self.fire_deadline(kind);
            debug_assert!(
                self.check_state_invariants().is_ok(),
                "state invariant violated after deadline {kind:?}: {:?}",
                self.check_state_invariants()
            );
            all.extend(self.enforce_hover_wake(effects));
            fired = fired.saturating_add(1);
            if fired >= 10_000 {
                break;
            }
        }
        all
    }

    /// Re-derives cached world state (calendar day/midnight, media playback clock, displays,
    /// pending deadlines, and retained surfaces) in one coherent pass.
    ///
    /// Routes through [`Self::enforce_hover_wake`] so Settings-open and display-suspended
    /// invariants stay structural.
    pub fn resync(&mut self, reason: ResyncReason, now: CoreTime) -> Effects<PlatformCommand> {
        self.now = now;
        let effects = self.execute_resync(reason, None, None);
        debug_assert!(
            self.check_state_invariants().is_ok(),
            "state invariant violated after resync: {:?}",
            self.check_state_invariants()
        );
        self.enforce_hover_wake(effects)
    }

    /// Structural state invariants checked after every transition in debug/test builds.
    fn check_state_invariants(&self) -> Result<(), &'static str> {
        let holds = self.reveal_holds();
        if holds.contains(RevealHolds::POINTER) && !self.is_pointer_inside() {
            return Err("POINTER hold requires pointer inside");
        }
        if holds.contains(RevealHolds::STAGED_CONFIRMATION)
            && self.phase != NotchPhase::ExpandedNotch
        {
            return Err("STAGED_CONFIRMATION hold outside ExpandedNotch");
        }
        if holds.contains(RevealHolds::EXPLICIT_OPEN) && self.phase != NotchPhase::ExpandedNotch {
            return Err("EXPLICIT_OPEN hold outside ExpandedNotch");
        }
        if holds.contains(RevealHolds::PREVIEW) && self.phase != NotchPhase::ExpandedNotch {
            return Err("PREVIEW hold outside ExpandedNotch");
        }
        if holds.contains(RevealHolds::SHARE_ACTIVE) && self.phase != NotchPhase::ExpandedNotch {
            return Err("SHARE_ACTIVE hold outside ExpandedNotch");
        }
        if matches!(self.surface_state, SurfaceState::Prewarmed) && !self.phase.is_dormant() {
            return Err("Prewarmed surface outside a dormant phase");
        }
        if self.phase.is_visible() && !matches!(self.surface_state, SurfaceState::Live) {
            return Err("visible phase requires a Live surface");
        }
        if matches!(self.phase, NotchPhase::DeepDormant)
            && matches!(self.surface_state, SurfaceState::Live)
        {
            return Err("DeepDormant requires a Released or Prewarmed surface");
        }
        if self.display_suspended
            && (self.phase != NotchPhase::DeepDormant
                || !matches!(self.surface_state, SurfaceState::Released)
                || !holds.is_empty())
        {
            return Err("display suspension requires DeepDormant, Released, no holds");
        }
        if self.settings_open
            && self.display_suspended
            && (self.phase != NotchPhase::DeepDormant
                || !matches!(self.surface_state, SurfaceState::Released))
        {
            return Err("Settings open while display suspended must stay Deep/Released");
        }
        Ok(())
    }

    /// One invariant: while Settings is frontmost-modal or the display is suspended, no command
    /// path may arm the passive hover wake. Paths that legitimately want it (deep park, media
    /// entering the pill, a display reconnect) still express intent; this gate makes the
    /// suspension structural instead of relying on each transition remembering it.
    fn enforce_hover_wake(&self, effects: Effects<PlatformCommand>) -> Effects<PlatformCommand> {
        let mut normalized = Effects::none();
        for effect in effects {
            match effect {
                PlatformCommand::SetPassiveEdgeMonitor { enabled } => {
                    let enabled = enabled && self.hover_wake_allowed();
                    let decision = if enabled { "arm" } else { "disarm" };
                    normalized.push(hover_trace(
                        "monitor",
                        decision,
                        self.monitor_reason(enabled),
                    ));
                    normalized.push(PlatformCommand::SetPassiveEdgeMonitor { enabled });
                }
                other => normalized.push(other),
            }
        }
        normalized
    }

    /// Why the passive monitor is being armed or disarmed, as a stable trace token.
    fn monitor_reason(&self, enabled: bool) -> &'static str {
        if self.settings_open {
            "settings-open"
        } else if self.display_suspended {
            "display-suspended"
        } else if enabled {
            match self.phase {
                NotchPhase::WarmDormant => "warm-dormant",
                NotchPhase::DeepDormant => "deep-dormant",
                NotchPhase::CompactPill => "compact-pill",
                NotchPhase::ExpandedNotch => "expanded",
            }
        } else {
            "expanded"
        }
    }

    fn dispatch_event(&mut self, event: PlatformEvent) -> Effects<PlatformCommand> {
        match event {
            PlatformEvent::DisplaysChanged(displays) => self.on_displays_changed(displays),
            PlatformEvent::ActiveDisplayChanged { display_uuid } => {
                self.on_active_display_changed(display_uuid)
            }
            PlatformEvent::FullscreenStateChanged(states) => {
                self.on_fullscreen_state_changed(states)
            }
            PlatformEvent::PointerEnteredNotch => self.on_pointer_entered(),
            PlatformEvent::PointerLeftNotch => self.on_pointer_left(),
            PlatformEvent::OverlayFocusLost => self.on_overlay_focus_lost(),
            PlatformEvent::PointerWakeArmed { pointer_inside } => {
                self.on_pointer_wake_armed(pointer_inside)
            }
            PlatformEvent::DragEnteredNotch => self.on_drag_wake(),
            PlatformEvent::DragLeftNotch => self.on_drop_session_changed(false, None),
            PlatformEvent::DropSessionChanged { active, zone } => {
                self.on_drop_session_changed(active, zone)
            }
            PlatformEvent::DropFilesDropped { zone, paths } => {
                self.on_drop_files_dropped(zone, paths)
            }
            PlatformEvent::DropPayloadRejected { zone, message } => {
                self.on_drop_payload_rejected(zone, message)
            }
            PlatformEvent::NotchClicked | PlatformEvent::ToggleNotch => self.on_toggle(),
            PlatformEvent::PreviewNotch { duration_ms } => self.on_preview(duration_ms),
            PlatformEvent::EscapePressed => self.on_escape(),
            PlatformEvent::MediaActivityChanged { active } => self.on_media_activity(active),
            PlatformEvent::BatteryAlertChanged { active } => self.on_battery_alert(active),
            PlatformEvent::BatteryUpdated(snapshot) => self.on_battery_updated(snapshot),
            PlatformEvent::LowPowerModeChanged { enabled } => self.on_low_power_mode(enabled),
            PlatformEvent::SetCloseFence { fenced } => self.on_close_fence(fenced),
            PlatformEvent::ForceDeepDormant => self.on_force_deep_dormant(),
            PlatformEvent::SettingsOpened => self.on_settings_opened(),
            PlatformEvent::SettingsClosed => self.on_settings_closed(),
            PlatformEvent::TrayAction(action) => self.on_tray_action(action),
            PlatformEvent::ConfigUpdated(config) => self.on_config_updated(*config),
            PlatformEvent::SetCalendarEnabled(enabled) => {
                self.app_config.calendar_enabled = enabled;
                crate::diag::event(Level::Info, "calendar.persist_enabled")
                    .field("enabled", enabled)
                    .field("via", "notch_enable")
                    .emit();
                let mut effects = self.calendar.set_enabled(enabled, self.is_expanded());
                if !enabled {
                    self.deadlines.cancel(TimerKind::CalendarMidnightRollover);
                }
                // Persist at the moment the user enables it, exactly like the Settings
                // window's ConfigChanged path. Without this a quit/relaunch (or a config
                // rewrite by another build) loses calendar_enabled and the notch asks to
                // "Enable Calendar" again even though TCC already granted access.
                effects.push(PlatformCommand::SaveConfig(Box::new(
                    self.app_config.clone(),
                )));
                effects
            }
            PlatformEvent::CalendarAccessRequested => {
                self.app_config.calendar_enabled = true;
                crate::diag::event(Level::Info, "calendar.persist_enabled")
                    .field("enabled", true)
                    .field("via", "notch_grant")
                    .emit();
                let mut effects = self.calendar.on_access_requested();
                // Granting is an explicit enable intent; heal a config that was rewritten
                // externally while the app was running.
                effects.push(PlatformCommand::SaveConfig(Box::new(
                    self.app_config.clone(),
                )));
                effects
            }
            PlatformEvent::CalendarAuthChanged(status) => {
                let effects = self.calendar.on_auth_changed(status);
                if !self.calendar.is_enabled()
                    || self.calendar.auth_status() != CalendarAuthStatus::Authorized
                {
                    self.deadlines.cancel(TimerKind::CalendarMidnightRollover);
                }
                effects
            }
            PlatformEvent::CalendarUpdated {
                snapshot,
                now_epoch_secs,
            } => {
                if let Some(delay) = self.calendar.on_updated(snapshot, now_epoch_secs) {
                    self.deadlines.arm(
                        TimerKind::CalendarMidnightRollover,
                        self.now.saturating_add(delay),
                    );
                }
                Effects::none()
            }
            PlatformEvent::CalendarStoreChanged => self.calendar.on_store_changed(),
            PlatformEvent::SelectCalendarDay { index } => self.calendar.on_select_day(index),
            PlatformEvent::SelectCalendarWeek { week_offset } => {
                self.calendar.on_select_week(week_offset)
            }
            PlatformEvent::CalendarToday => self.calendar.on_return_to_today(),
            PlatformEvent::ToggleReminder { id } => self.calendar.on_toggle_reminder(id),
            PlatformEvent::CalendarReminderSaveFailed {
                id,
                reverted_completed,
            } => {
                self.calendar
                    .on_reminder_save_failed(&id, reverted_completed);
                Effects::none()
            }
            PlatformEvent::SelectTab(tab) => self.on_select_tab(tab),
            PlatformEvent::ShelfItemsLoaded(items) => {
                let mut effects = self.shelf.on_items_loaded(items);
                if self.is_expanded() && self.active_tab == NotchTab::Shelf {
                    effects.extend(self.shelf.on_tab_activated());
                    effects.extend(self.shelf.request_visible_thumbnails());
                }
                effects
            }
            PlatformEvent::ShelfTextsPasted { texts } => self.on_shelf_texts_pasted(texts),
            PlatformEvent::ShelfFilesPasted { paths } => self.on_shelf_files_pasted(paths),
            PlatformEvent::ShelfImagePasted { path, display_name } => {
                self.on_shelf_image_pasted(path, display_name)
            }
            PlatformEvent::ShelfPasteRequested => self.on_shelf_paste_requested(),
            PlatformEvent::ShelfPasteHotkeyPressed => self.on_shelf_paste_hotkey_pressed(),
            PlatformEvent::ShelfCopyRequested => self.on_shelf_copy_requested(),
            PlatformEvent::ShelfQuickLookRequested => self.on_shelf_quicklook_requested(),
            PlatformEvent::ShelfQuickLookClosed { resume_keys } => {
                self.on_shelf_quicklook_closed(resume_keys)
            }
            PlatformEvent::SelectShelfItem { id } => {
                self.on_shelf_selection_click(id, ShelfClick::Replace)
            }
            PlatformEvent::PressShelfItem { id } => {
                self.on_shelf_selection_click(id, ShelfClick::Press)
            }
            PlatformEvent::ToggleShelfSelection { id } => {
                self.on_shelf_selection_click(id, ShelfClick::Toggle)
            }
            PlatformEvent::ExtendShelfSelection { id } => {
                self.on_shelf_selection_click(id, ShelfClick::Extend)
            }
            PlatformEvent::RemoveShelfSelection => self.shelf.on_remove_selection(),
            PlatformEvent::ShelfItemPrepared {
                id,
                canonical_path,
                bookmark_b64,
                file_size,
                is_dir,
                export_path,
            } => self.shelf.on_item_prepared(
                id,
                canonical_path,
                bookmark_b64,
                file_size,
                is_dir,
                export_path,
            ),
            PlatformEvent::ShelfItemInvalidated { id } => self.shelf.on_item_invalidated(&id),
            PlatformEvent::ShelfThumbnailReady {
                id,
                epoch,
                thumbnail,
            } => {
                let _ = self.shelf.on_thumbnail_ready(id, epoch, thumbnail);
                Effects::none()
            }
            PlatformEvent::RevealShelfItem { id } => self.shelf.on_reveal_item(&id),
            PlatformEvent::RemoveShelfItem { id } => self.shelf.on_remove_item(&id),
            PlatformEvent::SetShelfPage { page } => self.shelf.on_set_page(
                page,
                self.is_expanded() && self.active_tab == NotchTab::Shelf,
            ),
            PlatformEvent::ShareShelfItem { id, target, anchor } => {
                self.on_share_shelf_item(&id, target, anchor)
            }
            PlatformEvent::ShareStagedShelfItems { target, anchor } => {
                self.on_share_staged_shelf_items(target, anchor)
            }
            PlatformEvent::ShareCompleted { session_id } => {
                if self.share.on_completed(session_id) && self.phase == NotchPhase::ExpandedNotch {
                    self.maybe_schedule_collapse()
                } else {
                    Effects::none()
                }
            }
            PlatformEvent::ShareCancelled { session_id } => {
                if self.share.on_cancelled(session_id) && self.phase == NotchPhase::ExpandedNotch {
                    self.maybe_schedule_collapse()
                } else {
                    Effects::none()
                }
            }
            PlatformEvent::ShareFailed { session_id, reason } => {
                if self.share.on_failed(session_id, reason)
                    && self.phase == NotchPhase::ExpandedNotch
                {
                    self.maybe_schedule_collapse()
                } else {
                    Effects::none()
                }
            }
            PlatformEvent::MediaPlaybackUpdated(track) => self.on_media_playback_updated(track),
            PlatformEvent::MediaPlaybackObserved {
                track,
                measured_age_secs,
                receipt_latency_secs,
            } => self.on_media_playback_observed(track, measured_age_secs, receipt_latency_secs),
            PlatformEvent::MediaPlaybackCleared => self.on_media_playback_cleared(),
            PlatformEvent::MediaSourceCleared { provider } => {
                self.on_media_source_cleared(provider)
            }
            PlatformEvent::MediaArtworkUpdated { owner, artwork } => {
                self.on_media_artwork_updated(owner, artwork);
                Effects::none()
            }
            PlatformEvent::MediaHelperStatusChanged(info) => {
                self.media.on_helper_status(info);
                Effects::none()
            }
            PlatformEvent::MediaTransport { command, now_secs } => {
                self.on_media_transport(command, now_secs)
            }
            PlatformEvent::SystemWillSleep { now } => self.on_system_will_sleep(now),
            PlatformEvent::SystemDidWake {
                now,
                wall_epoch_secs,
            } => self.on_system_did_wake(now, wall_epoch_secs),
        }
    }

    /// Clicking a Shelf row selects it (plain, Cmd, or Shift) and enters the same explicit
    /// keyboard mode as the Shelf tab; the panel takes the keys without activating Glance.
    fn on_shelf_selection_click(
        &mut self,
        id: String,
        click: ShelfClick,
    ) -> Effects<PlatformCommand> {
        let mut effects = match click {
            ShelfClick::Replace => self.shelf.on_select_item(&id),
            ShelfClick::Press => self.shelf.on_press_item(&id),
            ShelfClick::Toggle => self.shelf.on_toggle_selection_item(&id),
            ShelfClick::Extend => self.shelf.on_extend_selection(&id),
        };
        if self.is_expanded() && self.active_tab == NotchTab::Shelf {
            effects.push(PlatformCommand::RequestOverlayKeys);
        }
        effects
    }

    fn on_select_tab(&mut self, tab: NotchTab) -> Effects<PlatformCommand> {
        let leaving_shelf = self.active_tab == NotchTab::Shelf && tab != NotchTab::Shelf;
        self.active_tab = tab;
        let mut effects = if leaving_shelf {
            // The Shelf is the notch's only keyboard mode: returning to Home hands the keys
            // back to the app underneath without collapsing the notch.
            Effects::one(PlatformCommand::ReleaseOverlayKeys)
        } else {
            Effects::none()
        };
        if !self.is_expanded() || tab != NotchTab::Shelf {
            return effects;
        }
        // The Shelf is the notch's only keyboard mode. Re-clicking its active tab requests the
        // keys again, so a collapse/re-expand does not need a second click to type.
        effects.push(PlatformCommand::RequestOverlayKeys);
        effects.extend(self.shelf.on_tab_activated());
        effects.extend(self.shelf.request_visible_thumbnails());
        effects
    }

    fn on_displays_changed(&mut self, displays: Vec<DisplayGeometry>) -> Effects<PlatformCommand> {
        self.display_world.apply_displays(displays);
        // A screen-parameter notification reaches the native tracker even when the target
        // display did not move. Reconcile selection first, then ALWAYS re-publish the visible
        // pill's exact shape while it is still shown (07-F2): connecting/disconnecting a
        // secondary monitor and moving the target geometry must never leave the wings on the
        // narrow notch band.
        let mut effects = self.reconcile_display_selection(true);
        self.maintain_compact_pill_focus(&mut effects);
        effects
    }

    /// Ensures the visible compact pill keeps its exact passive-edge focus shape after a
    /// display change, without duplicating an identical command already queued by a
    /// transition inside reconciliation.
    fn maintain_compact_pill_focus(&self, effects: &mut Effects<PlatformCommand>) {
        if !self.compact_pill_focus_should_be_live() {
            return;
        }
        let focus = self.compact_pill_focus_rect();
        if effects
            .clone()
            .into_iter()
            .any(|command| matches!(command, PlatformCommand::SetPassiveEdgeFocus(current) if current == focus))
        {
            return;
        }
        effects.push(PlatformCommand::SetPassiveEdgeFocus(focus));
    }

    fn on_active_display_changed(
        &mut self,
        display_uuid: Option<String>,
    ) -> Effects<PlatformCommand> {
        if self.display_world.focused_display_uuid() == display_uuid.as_deref() {
            return Effects::none();
        }
        self.display_world.apply_focused_display(display_uuid);
        if self.display_world.displays().is_empty() {
            return Effects::none();
        }
        self.reconcile_display_selection(false)
    }

    fn on_fullscreen_state_changed(
        &mut self,
        states: Vec<DisplayFullscreenState>,
    ) -> Effects<PlatformCommand> {
        if self.display_world.fullscreen_states() == states {
            return Effects::none();
        }
        let prev_alert = self.battery.has_active_alert();
        self.display_world.apply_fullscreen_states(states);
        self.reconcile_live_activity(prev_alert)
    }

    /// Whether the compact pill is shown and its passive edge shape should be maintained.
    fn compact_pill_focus_should_be_live(&self) -> bool {
        self.phase == NotchPhase::CompactPill
            && !self.display_suspended
            && !self.settings_open
            && !self.is_fullscreen_auto_hidden()
    }

    fn reconcile_display_selection(&mut self, republish_focus: bool) -> Effects<PlatformCommand> {
        let was_suspended = self.display_suspended;
        let prev_display = self.display_world.active_display().cloned();
        let prev_display_id = prev_display.as_ref().map(|d| d.display_id);
        let prev_geometry = self.geometry;
        let prev_auto_hidden = self.is_fullscreen_auto_hidden();
        let prev_alert = self.battery.has_active_alert();

        let selection = self.display_world.resolve_target(
            self.app_config.preferred_display_uuid.as_deref(),
            self.app_config.auto_switch_display,
        );

        match selection {
            DisplaySelection::Preferred(selected)
            | DisplaySelection::Primary(selected)
            | DisplaySelection::Fallback(selected) => {
                self.display_suspended = false;
                self.geometry = NotchGeometry::from_display(&selected);
                let target_changed = was_suspended
                    || prev_display.as_ref().is_none_or(|prev| {
                        prev.display_id != selected.display_id
                            || prev.frame != selected.frame
                            || prev_geometry != self.geometry
                    });
                let switched_monitor =
                    prev_display_id.is_some_and(|prev_id| prev_id != selected.display_id);
                let next_id = selected.display_id;

                let mut effects = Effects::none();
                let mut cleared_hover = false;
                if switched_monitor && self.phase != NotchPhase::ExpandedNotch {
                    if self.is_hovered() {
                        self.clear_hover_holds();
                        cleared_hover = true;
                    }
                    effects.extend(self.cancel_hover_enter());
                    effects.extend(self.cancel_synthetic_hover());
                }
                if target_changed {
                    effects.push(PlatformCommand::SetOverlayDisplay {
                        display_id: Some(next_id),
                    });
                }
                if target_changed && !republish_focus && self.compact_pill_focus_should_be_live() {
                    // Target switches from Settings config or focused-display hints also move
                    // the pill shape. `on_displays_changed` passes `republish_focus = true`
                    // and publishes after reconciliation (including unchanged targets).
                    effects.push(PlatformCommand::SetPassiveEdgeFocus(
                        self.compact_pill_focus_rect(),
                    ));
                }
                if was_suspended {
                    if self.should_show_compact_pill() {
                        effects.extend(self.enter_compact_pill());
                    } else {
                        effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: true });
                    }
                } else if self.is_fullscreen_auto_hidden() != prev_auto_hidden {
                    effects.extend(self.reconcile_live_activity(prev_alert));
                }
                if cleared_hover
                    && self.phase == NotchPhase::WarmDormant
                    && !self.drop.is_active()
                    && !self.deadlines.is_armed(TimerKind::DeepDormant)
                {
                    if self.config.deep_dormant_timeout.is_zero() {
                        effects.extend(self.enter_deep_dormant(false));
                    } else {
                        effects.extend(self.arm_deep_dormant());
                    }
                }
                effects
            }
            DisplaySelection::Suspended => {
                self.display_suspended = true;
                self.geometry = NotchGeometry::fallback();
                if was_suspended && self.phase == NotchPhase::DeepDormant {
                    Effects::none()
                } else {
                    self.enter_suspended()
                }
            }
        }
    }

    fn enter_suspended(&mut self) -> Effects<PlatformCommand> {
        self.calendar.on_notch_collapsed();
        self.holds = RevealHolds::NONE;
        self.pointer = PointerPresence::Outside;
        self.drop.clear();
        self.pending_airdrop_drop = None;
        self.surface_state = SurfaceState::Released;
        let mut effects = self.share.cancel_active();
        effects.extend(self.cancel_all_timers());
        self.phase = NotchPhase::DeepDormant;
        let _ = self.shelf.clear_thumbnails();
        self.media.on_deep_dormant();
        effects.extend(self.cancel_media_pause_grace());
        effects.extend(self.dismiss_battery_alert());
        effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
        effects.extend(self.unregister_shelf_paste_shortcut());
        effects.push(PlatformCommand::ReleaseOverlayKeys);
        effects.push(PlatformCommand::ParkGpuSurface);
        effects.push(PlatformCommand::TrimEphemeralCaches);
        effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: false });
        effects
    }

    fn clear_hover_holds(&mut self) {
        self.holds
            .remove(RevealHolds::POINTER.union(RevealHolds::STAGED_CONFIRMATION));
    }

    /// Applies one monitor-arm pointer observation. An outside report always clears the
    /// dismissal fence; an inside report preserves an active fence until a real pointer edge
    /// or an outside re-arm releases it.
    fn observe_pointer_wake(&mut self, pointer_inside: bool) {
        self.pointer = if pointer_inside {
            match self.pointer {
                PointerPresence::Fenced => PointerPresence::Fenced,
                PointerPresence::Inside | PointerPresence::Outside => PointerPresence::Inside,
            }
        } else {
            PointerPresence::Outside
        };
    }

    /// Sets the dismissal fence only when the pointer is actually on the notch.
    fn fence_pointer_if_inside(&mut self) {
        self.pointer = if self.is_pointer_inside() {
            PointerPresence::Fenced
        } else {
            PointerPresence::Outside
        };
    }

    fn set_pointer_entered(&mut self) {
        // A real entry is an outside -> inside edge: it releases any dismissal fence.
        self.pointer = PointerPresence::Inside;
    }

    fn clear_pointer(&mut self) {
        self.pointer = PointerPresence::Outside;
    }

    fn clear_dismissal_fence(&mut self) {
        if matches!(self.pointer, PointerPresence::Fenced) {
            self.pointer = PointerPresence::Inside;
        }
    }

    fn on_pointer_wake_armed(&mut self, pointer_inside: bool) -> Effects<PlatformCommand> {
        // A monitor re-arm while Settings is frontmost-modal or the display is gone is stale:
        // the native monitor is not armed in that state, and no hover may start behind Settings.
        if !self.hover_wake_allowed() {
            return Effects::one(hover_trace(
                "armed",
                "suppress",
                self.hover_wake_block_reason().unwrap_or("hover-suspended"),
            ));
        }
        let fenced = self.has_dismissal_fence();
        let was_hovered = self.is_hovered();
        self.observe_pointer_wake(pointer_inside);
        let mut effects = self.cancel_synthetic_hover();
        let mut armed_compact_pointer = false;
        if pointer_inside && self.phase == NotchPhase::CompactPill && !fenced {
            effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::Regions));
            // The monitor was armed with the cursor already on the pill: treat that as the
            // normal entry so a wing hover still expands after the configured delay. A
            // deliberate dismissal fences this synthetic entry exactly like a real entry; the
            // outside branch below clears the fence once the cursor has genuinely left.
            self.holds.insert(RevealHolds::POINTER);
            armed_compact_pointer = true;
            effects.push(hover_trace("armed", "arm", "compact-pill-parked"));
            if self.config.hover_delay.is_zero() {
                effects.extend(self.expand());
            } else {
                effects.extend(self.arm_hover_enter());
            }
        }
        if !pointer_inside {
            // A tracker reset that reports the cursor outside an already-expanded notch is the
            // same fact a pointer-left event carries: release the scoped chord and run the
            // normal collapse grace. Otherwise the chord would outlive real pointer presence.
            if self.phase == NotchPhase::ExpandedNotch {
                self.clear_hover_holds();
                self.holds.remove(RevealHolds::EXPLICIT_OPEN);
                effects.push(hover_trace("armed", "disarm", "pointer-outside"));
                effects.extend(self.sync_shelf_paste_shortcut());
                effects.extend(self.maybe_schedule_collapse());
                return effects;
            }
            if self.phase == NotchPhase::CompactPill {
                // A focus/wake re-arm with the cursor outside means the pending reveal is no
                // longer hovered. Without this, a stale hover timer could open the notch even
                // though the pointer had already left the pill. The pill is click-through
                // again until the next real entry.
                self.clear_hover_holds();
                effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
                effects.extend(self.cancel_hover_enter());
            }
            // The cursor was outside when tracking resumed, so there is nothing to leave; a
            // surface warmed for an entry the monitor missed must not stay hidden-but-live.
            self.holds.remove(RevealHolds::POINTER);
            effects.push(hover_trace("armed", "disarm", "pointer-outside"));
            effects.extend(self.park_prewarmed_surface());
            effects.extend(self.sync_shelf_paste_shortcut());
            return effects;
        }
        let hovered_now = was_hovered || armed_compact_pointer;
        if fenced || hovered_now || self.drop.is_active() || !self.phase.is_dormant() {
            let reason = if fenced {
                "dismissal-fence"
            } else if hovered_now {
                "already-hovered"
            } else if self.drop.is_active() {
                "drop-active"
            } else {
                "not-dormant"
            };
            // A parked cursor reported inside an already-expanded notch is real pointer
            // presence there; let the pointer hold own the scoped `Cmd+V` again.
            if !fenced && self.phase == NotchPhase::ExpandedNotch {
                self.holds.insert(RevealHolds::POINTER);
                self.holds.remove(RevealHolds::EXPLICIT_OPEN);
            }
            effects.push(hover_trace("armed", "suppress", reason));
            effects.extend(self.sync_shelf_paste_shortcut());
            return effects;
        }
        if !self.synthetic_hover_allowed() {
            effects.push(hover_trace("armed", "suppress", "fullscreen-auto-hide"));
            effects.extend(self.sync_shelf_paste_shortcut());
            return effects;
        }
        effects.push(hover_trace("armed", "arm", "parked-cursor"));
        // A parked cursor synthesizes an entry after a short debounce; warm the surface now so
        // that debounce overlaps surface creation rather than following it.
        effects.extend(self.cancel_gpu_release());
        effects.extend(self.prewarm_for_wake(false));
        effects.extend(self.arm_synthetic_hover());
        effects.extend(self.sync_shelf_paste_shortcut());
        effects
    }

    fn on_pointer_entered(&mut self) -> Effects<PlatformCommand> {
        let mut effects = self.cancel_preview();
        if self.settings_open {
            effects.push(hover_trace("pointer", "suppress", "settings-open"));
            return effects;
        }
        // A real entry is an outside -> inside edge: the native tracker only emits it on a
        // crossing. It therefore proves the cursor left, wherever the fence was set, so a
        // dismissal that no leave was ever observed to clear cannot outlive it (REG-025). The
        // parked-cursor re-arm is a separate `PointerWakeArmed { pointer_inside: true }` event
        // and stays fenced until a real leave or an outside re-arm.
        self.set_pointer_entered();
        effects.extend(self.cancel_synthetic_hover());
        if self.phase == NotchPhase::CompactPill {
            effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::Regions));
        }
        if self.display_suspended || self.is_hovered() {
            // The pointer is inside an expanded notch even when another cause (a staged paste)
            // already holds it open: pointer presence still owns the scoped `Cmd+V`.
            if !self.display_suspended && self.phase == NotchPhase::ExpandedNotch {
                self.holds.insert(RevealHolds::POINTER);
                self.holds.remove(RevealHolds::EXPLICIT_OPEN);
            }
            effects.push(hover_trace(
                "pointer",
                "suppress",
                if self.display_suspended {
                    "display-suspended"
                } else {
                    "already-hovered"
                },
            ));
            effects.extend(self.sync_shelf_paste_shortcut());
            return effects;
        }
        self.holds.insert(RevealHolds::POINTER);
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        effects.push(hover_trace(
            "pointer",
            "arm",
            match self.phase {
                NotchPhase::WarmDormant => "warm-dormant",
                NotchPhase::DeepDormant => "deep-dormant",
                NotchPhase::CompactPill => "compact-pill",
                NotchPhase::ExpandedNotch => "expanded",
            },
        ));
        effects.extend(match self.phase {
            NotchPhase::WarmDormant => {
                let mut e = self.cancel_deep_dormant();
                e.extend(self.cancel_gpu_release());
                // A released warm shell has no surface; make the device while the hover
                // delay runs instead of paying it after the timer.
                e.extend(self.prewarm_for_wake(true));
                if self.config.hover_delay.is_zero() {
                    e.extend(self.expand());
                } else {
                    e.extend(self.arm_hover_enter());
                }
                e
            }
            NotchPhase::DeepDormant => {
                let mut e = self.prewarm_for_wake(true);
                if self.config.hover_delay.is_zero() {
                    e.extend(self.expand());
                } else {
                    e.extend(self.arm_hover_enter());
                }
                e
            }
            NotchPhase::CompactPill => {
                // A click on the visible pill must reach Glance for the whole hover delay,
                // not fall through: arm Regions on entry, then arm the reveal.
                let mut e =
                    Effects::one(PlatformCommand::SetOverlayInput(OverlayInputMode::Regions));
                if self.config.hover_delay.is_zero() {
                    e.extend(self.expand());
                } else {
                    e.extend(self.arm_hover_enter());
                }
                e
            }
            NotchPhase::ExpandedNotch => self.cancel_hover_leave(),
        });
        effects.extend(self.sync_shelf_paste_shortcut());
        effects
    }

    fn on_pointer_left(&mut self) -> Effects<PlatformCommand> {
        self.clear_pointer();
        let mut effects = self.cancel_synthetic_hover();
        if self.phase == NotchPhase::CompactPill {
            effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
        }
        // Cmd+V belongs to the app underneath from the first pointer-left event: the collapse
        // grace only keeps the notch visible, it never keeps the chord captured.
        effects.extend(self.unregister_shelf_paste_shortcut());
        if !self.is_hovered() {
            // A wake-armed prewarm exists before the synthetic entry marks the notch hovered;
            // leaving the band in that window must still release the surface.
            effects.extend(self.park_prewarmed_surface());
            return effects;
        }
        self.clear_hover_holds();
        effects.push(hover_trace("pointer", "disarm", "pointer-left"));
        effects.extend(match self.phase {
            NotchPhase::WarmDormant => {
                let mut e = self.cancel_hover_enter();
                if !self.drop.is_active() && !self.deadlines.is_armed(TimerKind::DeepDormant) {
                    if self.config.deep_dormant_timeout.is_zero() {
                        e.extend(self.enter_deep_dormant(false));
                    } else {
                        e.extend(self.arm_deep_dormant());
                    }
                }
                e
            }
            NotchPhase::DeepDormant => {
                let mut e = self.cancel_hover_enter();
                e.extend(self.park_prewarmed_surface());
                e
            }
            NotchPhase::CompactPill => self.cancel_hover_enter(),
            NotchPhase::ExpandedNotch => self.maybe_schedule_collapse(),
        });
        effects
    }

    fn on_overlay_focus_lost(&mut self) -> Effects<PlatformCommand> {
        if self.phase == NotchPhase::ExpandedNotch && !self.settings_open {
            Effects::one(PlatformCommand::ResyncOverlayPointer)
        } else {
            Effects::none()
        }
    }

    /// Passive top-edge drag wake. It must never downgrade an already zone-accurate session
    /// reported by the native drop view back to the neutral shell.
    fn on_drag_wake(&mut self) -> Effects<PlatformCommand> {
        if self.drop.is_active() {
            return Effects::none();
        }
        self.on_drop_session_changed(true, None)
    }

    fn on_drop_session_changed(
        &mut self,
        active: bool,
        zone: Option<DropZone>,
    ) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let was_active = self.drop.is_active();
        let changed = self.drop.apply(DropTarget { active, zone });
        if !active {
            if !changed {
                return Effects::none();
            }
            return match self.phase {
                NotchPhase::ExpandedNotch => self.maybe_schedule_collapse(),
                NotchPhase::WarmDormant
                    if !self.is_hovered() && !self.deadlines.is_armed(TimerKind::DeepDormant) =>
                {
                    if self.config.deep_dormant_timeout.is_zero() {
                        self.enter_deep_dormant(false)
                    } else {
                        self.arm_deep_dormant()
                    }
                }
                NotchPhase::WarmDormant | NotchPhase::DeepDormant | NotchPhase::CompactPill => {
                    Effects::none()
                }
            };
        }

        if was_active {
            // Zone-only changes are pure highlight revisions; keeping the open shell and its
            // thumbnails untouched is what makes drag tracking cheap and flicker-free.
            return Effects::none();
        }

        let was_shelf = self.is_expanded() && self.active_tab == NotchTab::Shelf;
        self.active_tab = NotchTab::Shelf;
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        match self.phase {
            NotchPhase::WarmDormant | NotchPhase::DeepDormant | NotchPhase::CompactPill => {
                self.expand()
            }
            NotchPhase::ExpandedNotch => {
                let mut effects = self.cancel_hover_leave();
                if !was_shelf {
                    effects.extend(self.shelf.request_visible_thumbnails());
                }
                effects
            }
        }
    }

    fn on_drop_files_dropped(
        &mut self,
        zone: DropZone,
        paths: Vec<std::path::PathBuf>,
    ) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let was_shelf = self.is_expanded() && self.active_tab == NotchTab::Shelf;
        self.drop.clear();
        self.drop.clear_rejection();
        if zone == DropZone::AirDrop && paths.is_empty() {
            return match self.phase {
                NotchPhase::ExpandedNotch => self.maybe_schedule_collapse(),
                NotchPhase::WarmDormant | NotchPhase::DeepDormant | NotchPhase::CompactPill => {
                    Effects::none()
                }
            };
        }
        self.active_tab = NotchTab::Shelf;
        match zone {
            DropZone::Shelf => {
                // Staging a file keeps the notch open for confirmation.
                self.holds.insert(RevealHolds::STAGED_CONFIRMATION);
                self.holds.remove(RevealHolds::EXPLICIT_OPEN);
                let drop_effects = self.shelf.on_files_dropped(paths);
                let mut effects = if self.phase != NotchPhase::ExpandedNotch {
                    self.expand()
                } else {
                    let mut e = self.cancel_hover_leave();
                    if !was_shelf {
                        e.extend(self.shelf.request_visible_thumbnails());
                    }
                    e
                };
                effects.extend(drop_effects);
                effects
            }
            DropZone::AirDrop => {
                // AirDrop is a share-only destination: files are never staged onto the Shelf.
                // A drop that beats the expansion is queued and flushed by `expand` after the
                // overlay resize/show commands, so the native sheet anchors to the visible panel.
                self.holds.remove(RevealHolds::EXPLICIT_OPEN);
                if self.phase != NotchPhase::ExpandedNotch {
                    self.pending_airdrop_drop = Some(paths);
                    return self.expand();
                }
                self.pending_airdrop_drop = None;
                let mut effects = self.cancel_hover_leave();
                effects.extend(self.begin_airdrop_drop_share(paths));
                effects
            }
        }
    }

    /// Shows a refused promise/image payload by opening the Shelf tab with a bounded reason.
    ///
    /// A rejection arrives after `performDragOperation`, so the drag session may have ended
    /// already; opening here is what makes an otherwise silent failure visible.
    fn on_drop_payload_rejected(
        &mut self,
        zone: DropZone,
        message: String,
    ) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        self.drop.reject(zone, &message);
        self.holds.insert(RevealHolds::STAGED_CONFIRMATION);
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        self.active_tab = NotchTab::Shelf;
        if self.phase != NotchPhase::ExpandedNotch {
            self.expand()
        } else {
            self.cancel_hover_leave()
        }
    }

    /// Starts the native AirDrop share for files dropped over the AirDrop zone, anchored inside
    /// that zone on the expanded overlay.
    fn begin_airdrop_drop_share(
        &mut self,
        paths: Vec<std::path::PathBuf>,
    ) -> Effects<PlatformCommand> {
        let items = paths
            .into_iter()
            .map(|path| ShareFileSpec {
                path,
                bookmark_b64: None,
            })
            .collect();
        let zone = DropLayout::default().airdrop;
        let anchor = Some(ShareAnchor {
            x: zone.x + zone.width * 0.5,
            y: zone.y + zone.height * 0.5,
        });
        self.share.begin_share(ShareTarget::AirDrop, items, anchor)
    }

    fn on_toggle(&mut self) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let mut effects = self.cancel_preview();
        match self.phase {
            NotchPhase::WarmDormant | NotchPhase::DeepDormant | NotchPhase::CompactPill => {
                effects.extend(self.expand());
                // An explicit reveal with no pointer/staged hold is its own hold once expanded;
                // when the pointer already owns the reveal, leaving still collapses as usual.
                if !self.is_hovered() {
                    self.holds.insert(RevealHolds::EXPLICIT_OPEN);
                }
            }
            NotchPhase::ExpandedNotch => {
                self.clear_hover_holds();
                self.holds.remove(RevealHolds::EXPLICIT_OPEN);
                self.drop.clear();
                // The dismissal fence exists to stop a cursor that is still parked on the
                // notch from reopening it. A dismiss from the menu bar or a keyboard shortcut
                // with the pointer elsewhere is followed by a deliberate move into the band,
                // so it must not set a fence the machine cannot observe leaving.
                self.fence_pointer_if_inside();
                effects.extend(self.share.cancel_active());
                effects.extend(self.collapse_from_expanded());
            }
        }
        effects
    }

    /// Settings "Preview": reveal the notch now, then collapse from a one-shot timer. A user
    /// hover/toggle cancels the timer, so a preview can never collapse a notch the user has
    /// taken over; closing Settings ends the preview early through the ordinary collapse path
    /// in `on_settings_closed`, so the deadline never outlives the reveal.
    fn on_preview(&mut self, duration_ms: u32) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let mut effects = self.cancel_preview();
        if self.phase != NotchPhase::ExpandedNotch {
            effects.extend(self.expand());
        }
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        let delay = Duration::from_secs_f64((f64::from(duration_ms) / 1000.0).clamp(0.2, 3.0));
        self.deadlines
            .arm(TimerKind::PreviewToggle, self.now.saturating_add(delay));
        effects
    }

    fn on_escape(&mut self) -> Effects<PlatformCommand> {
        let mut cancel_preview = self.cancel_preview();
        match self.phase {
            NotchPhase::ExpandedNotch => {
                self.clear_hover_holds();
                self.holds.remove(RevealHolds::EXPLICIT_OPEN);
                self.drop.clear();
                self.fence_pointer_if_inside();
                cancel_preview.extend(self.share.cancel_active());
                cancel_preview.extend(self.collapse_from_expanded());
                cancel_preview
            }
            NotchPhase::WarmDormant | NotchPhase::DeepDormant | NotchPhase::CompactPill => {
                cancel_preview
            }
        }
    }

    /// The Shelf is the notch's only keyboard mode, so a `Cmd+V` that reaches the core can
    /// only mean "paste here" while that mode is open. The platform adapter performs one
    /// bounded general-pasteboard read (file URLs first, plain text as the fallback) and
    /// answers with [`PlatformEvent::ShelfFilesPasted`] or [`PlatformEvent::ShelfTextsPasted`].
    fn on_shelf_paste_requested(&mut self) -> Effects<PlatformCommand> {
        if self.is_expanded() && self.active_tab == NotchTab::Shelf {
            Effects::one(PlatformCommand::ReadShelfPasteboard)
        } else {
            Effects::none()
        }
    }

    /// The hover-scoped `Cmd+V` fired. Only the exact state that owns the registration accepts
    /// it: an expanded notch with the pointer still inside. The Home tab switches to the Shelf
    /// and asks for one bounded pasteboard read; it never asks for overlay keys.
    fn on_shelf_paste_hotkey_pressed(&mut self) -> Effects<PlatformCommand> {
        if !self.is_expanded()
            || !self.reveal_holds().contains(RevealHolds::POINTER)
            || !self.shelf_paste_shortcut_registered
        {
            return Effects::none();
        }
        self.active_tab = NotchTab::Shelf;
        let mut effects = self.shelf.on_tab_activated();
        effects.extend(self.shelf.request_visible_thumbnails());
        effects.push(PlatformCommand::ReadShelfPasteboard);
        effects
    }

    /// `Cmd+C` in the open Shelf copies the whole selection in one clipboard write: every
    /// selected file as a real file URL (plus its security-scoped bookmark) and every selected
    /// text snippet as plain text, in visual order. A file is never written as a bare path.
    ///
    /// Each selected snippet is its own [`ShelfClipboardItem::Text`], so the pasteboard keeps
    /// the sources separate. Dragging the same selection is one drag payload and therefore
    /// joins texts with `\n` in `glance-ui`; the two paths deliberately differ.
    fn on_shelf_copy_requested(&mut self) -> Effects<PlatformCommand> {
        if !self.is_expanded() || self.active_tab != NotchTab::Shelf {
            return Effects::none();
        }
        let items: Vec<ShelfClipboardItem> = self
            .shelf
            .selected_entries()
            .into_iter()
            .filter_map(|entry| match entry {
                crate::shelf::ShelfEntry::Text(text) => {
                    Some(ShelfClipboardItem::Text(text.text.clone()))
                }
                crate::shelf::ShelfEntry::File(file) if !file.is_offline() => {
                    Some(ShelfClipboardItem::File(ShareFileSpec {
                        path: file.outgoing_path().to_path_buf(),
                        bookmark_b64: file.bookmark_b64.clone(),
                    }))
                }
                // An offline entry has no readable payload; Cmd+C copies the rest of the
                // selection so one ejected volume cannot block the available files.
                crate::shelf::ShelfEntry::File(_) => None,
            })
            .collect();
        if items.is_empty() {
            return Effects::none();
        }
        Effects::one(PlatformCommand::WritePasteboardSelection { items })
    }

    /// Space in the open Shelf previews the whole selection in one Quick Look panel; Home,
    /// hidden notches, and empty shelves are silent. Entries are cloned once (text stays within
    /// its 64 KiB cap) and keep visual selection order.
    fn on_shelf_quicklook_requested(&mut self) -> Effects<PlatformCommand> {
        if !self.is_expanded() || self.active_tab != NotchTab::Shelf {
            return Effects::none();
        }
        let entries: Vec<crate::shelf::ShelfEntry> = self
            .shelf
            .selected_entries()
            .into_iter()
            .filter(|entry| !entry.is_offline())
            .cloned()
            .collect();
        if entries.is_empty() {
            return Effects::none();
        }
        Effects::one(PlatformCommand::PreviewShelfItems { entries })
    }

    /// The native panel closed. Only when Glance still owns the keyboard session and the Shelf
    /// keyboard mode is still open does the panel take the keys again; closing because the user
    /// switched away must never steal them back.
    fn on_shelf_quicklook_closed(&mut self, resume_keys: bool) -> Effects<PlatformCommand> {
        if resume_keys && self.is_expanded() && self.active_tab == NotchTab::Shelf {
            Effects::one(PlatformCommand::RequestOverlayKeys)
        } else {
            Effects::none()
        }
    }

    /// Stages pasted text, switches to the Shelf tab, reveals the notch, and keeps the new
    /// items on page 0. Text never requests file preparation or QuickLook thumbnails.
    fn on_shelf_texts_pasted(&mut self, texts: Vec<String>) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let paste_effects = self.shelf.on_texts_pasted(texts);
        if paste_effects.is_empty() {
            return Effects::none();
        }
        self.drop.clear();
        self.drop.clear_rejection();
        self.active_tab = NotchTab::Shelf;
        self.holds.insert(RevealHolds::STAGED_CONFIRMATION);
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        let mut effects = if self.phase != NotchPhase::ExpandedNotch {
            self.expand()
        } else {
            self.cancel_hover_leave()
        };
        effects.extend(paste_effects);
        effects
    }

    /// Stages pasted file URLs, switches to the Shelf tab, reveals the notch, and keeps the new
    /// files on page 0. The platform adapter creates the security-scoped bookmark and requests
    /// the bounded thumbnail through [`PlatformCommand::PrepareShelfItem`].
    fn on_shelf_files_pasted(
        &mut self,
        paths: Vec<std::path::PathBuf>,
    ) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let paste_effects = self.shelf.on_files_pasted(paths);
        if paste_effects.is_empty() {
            return Effects::none();
        }
        self.drop.clear();
        self.drop.clear_rejection();
        self.active_tab = NotchTab::Shelf;
        self.holds.insert(RevealHolds::STAGED_CONFIRMATION);
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        let mut effects = if self.phase != NotchPhase::ExpandedNotch {
            self.expand()
        } else {
            self.cancel_hover_leave()
        };
        effects.extend(paste_effects);
        effects
    }

    /// Stages one materialized clipboard image with a human title, switches to the Shelf tab,
    /// and reveals the notch. The cache file stays content-addressed; only the visible title
    /// is replaced.
    fn on_shelf_image_pasted(
        &mut self,
        path: std::path::PathBuf,
        display_name: String,
    ) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        // A repeat paste resolves to the same content-addressed cache file. It must not become
        // a duplicate, but it must still present the existing entry (reveal the tab, page to
        // it, select and highlight it) exactly like a fresh paste.
        let existing_id = self.shelf.same_content_id(&path);
        let paste_effects = self.shelf.on_image_pasted(path, display_name);
        if paste_effects.is_empty() {
            let Some(id) = existing_id else {
                return Effects::none();
            };
            if !self.shelf.present_existing_item(&id) {
                return Effects::none();
            }
        }
        self.drop.clear();
        self.drop.clear_rejection();
        self.active_tab = NotchTab::Shelf;
        self.holds.insert(RevealHolds::STAGED_CONFIRMATION);
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        let mut effects = if self.phase != NotchPhase::ExpandedNotch {
            self.expand()
        } else {
            self.cancel_hover_leave()
        };
        effects.extend(paste_effects);
        effects
    }

    fn on_share_shelf_item(
        &mut self,
        id: &str,
        target: ShareTarget,
        anchor: Option<ShareAnchor>,
    ) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let Some(file) = self
            .shelf
            .get(id)
            .and_then(crate::shelf::ShelfEntry::as_file)
        else {
            return Effects::none();
        };
        if file.is_offline() {
            return Effects::none();
        }
        let spec = ShareFileSpec {
            path: file.path.clone(),
            bookmark_b64: file.bookmark_b64.clone(),
        };
        let share_effects = self.share.begin_share(target, vec![spec], anchor);
        if share_effects.is_empty() {
            return Effects::none();
        }
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        let mut effects = self.cancel_hover_leave();
        effects.extend(share_effects);
        effects
    }

    fn on_share_staged_shelf_items(
        &mut self,
        target: ShareTarget,
        anchor: Option<ShareAnchor>,
    ) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let specs: Vec<ShareFileSpec> = self
            .shelf
            .items()
            .iter()
            .filter_map(crate::shelf::ShelfEntry::as_file)
            .filter(|file| !file.is_offline())
            .map(|file| ShareFileSpec {
                path: file.path.clone(),
                bookmark_b64: file.bookmark_b64.clone(),
            })
            .collect();
        let share_effects = self.share.begin_share(target, specs, anchor);
        if share_effects.is_empty() {
            return Effects::none();
        }
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        let mut effects = self.cancel_hover_leave();
        effects.extend(share_effects);
        effects
    }

    fn on_media_activity(&mut self, active: bool) -> Effects<PlatformCommand> {
        if self.media_active == active {
            return Effects::none();
        }
        let prev_alert = self.battery.has_active_alert();
        self.media_active = active;
        self.reconcile_live_activity(prev_alert)
    }

    fn on_media_playback_updated(&mut self, track: MediaTrack) -> Effects<PlatformCommand> {
        let now_secs = track.position_timestamp_secs;
        let prev_alert = self.battery.has_active_alert();
        let transition = self.media.on_playback_updated(track, self.media_active);
        self.media_active = transition.active;
        let mut effects = transition.effects;
        self.apply_pause_grace(transition.pause_grace);
        if now_secs.is_finite() && now_secs > 0.0 && self.media.evaluate_staleness(now_secs) {
            self.media_active = self.media.is_playing();
        }
        effects.extend(self.reconcile_live_activity(prev_alert));
        self.log_media_selection("updated");
        effects
    }

    fn on_media_playback_observed(
        &mut self,
        track: MediaTrack,
        measured_age_secs: f64,
        receipt_latency_secs: f64,
    ) -> Effects<PlatformCommand> {
        let now_secs = track.position_timestamp_secs;
        let prev_alert = self.battery.has_active_alert();
        let transition = self.media.on_playback_observed(
            track,
            measured_age_secs,
            receipt_latency_secs,
            self.media_active,
        );
        self.media_active = transition.active;
        let mut effects = transition.effects;
        self.apply_pause_grace(transition.pause_grace);
        if now_secs.is_finite() && now_secs > 0.0 && self.media.evaluate_staleness(now_secs) {
            self.media_active = self.media.is_playing();
        }
        effects.extend(self.reconcile_live_activity(prev_alert));
        self.log_media_selection("observed");
        effects
    }

    fn on_media_playback_cleared(&mut self) -> Effects<PlatformCommand> {
        let prev_alert = self.battery.has_active_alert();
        let pause_grace = self.media.on_playback_cleared();
        self.media_active = false;
        self.apply_pause_grace(pause_grace);
        let mut effects = Effects::none();
        effects.extend(self.reconcile_live_activity(prev_alert));
        self.log_media_selection("cleared");
        effects
    }

    fn on_media_source_cleared(&mut self, provider: MediaProvider) -> Effects<PlatformCommand> {
        let prev_alert = self.battery.has_active_alert();
        let transition = self.media.on_source_cleared(provider, self.media_active);
        self.media_active = transition.active;
        let mut effects = transition.effects;
        self.apply_pause_grace(transition.pause_grace);
        effects.extend(self.reconcile_live_activity(prev_alert));
        self.log_media_selection("source-cleared");
        effects
    }

    /// Evaluates media source staleness at `now_secs` and reconciles the automatic compact pill
    /// and live activity when the selected playing source became stale or ended with no live
    /// replacement (#133).
    pub fn evaluate_media_staleness(&mut self, now_secs: f64) -> Effects<PlatformCommand> {
        if !self.media.evaluate_staleness(now_secs) {
            return Effects::none();
        }
        let prev_alert = self.battery.has_active_alert();
        let live = self.media.is_playing();
        let mut effects = Effects::none();
        if self.media_active != live {
            self.media_active = live;
            effects.extend(self.reconcile_live_activity(prev_alert));
        }
        self.log_media_selection("stale");
        effects
    }

    /// One low-volume line per media transition: what was selected and, if the automatic pill
    /// stayed hidden, exactly which gate did it. Media bugs are otherwise invisible in the field
    /// (`Netflix` parsed, active, but suppressed by full-screen auto-hide looked like a drop).
    fn log_media_selection(&self, origin: &str) {
        let line = crate::diag::event(Level::Info, "media.selection").field("origin", origin);
        let line = match self.media.track() {
            Some(track) => line
                .private("title", &track.title)
                .field("source", track.resolved_source_label())
                .field("state", format_args!("{:?}", track.playback_state)),
            None => line.field("title", "none"),
        };
        line.field("active", self.media_active)
            .field("phase", format_args!("{:?}", self.phase))
            .field("pill", self.should_show_compact_pill())
            .field("fullscreen_hidden", self.is_fullscreen_auto_hidden())
            .emit();
    }

    fn on_media_artwork_updated(&mut self, owner: MediaIdentity, artwork: DecodedArtwork) {
        self.media.on_artwork_decoded(&owner, artwork);
    }

    fn on_media_transport(
        &mut self,
        command: MediaCommand,
        now_secs: f64,
    ) -> Effects<PlatformCommand> {
        let prev_alert = self.battery.has_active_alert();
        let (desired_active, mut effects, pause_grace) =
            self.media
                .on_transport(command, now_secs, self.media_active);
        if let Some(active) = desired_active {
            self.media_active = active;
        }
        self.apply_pause_grace(pause_grace);
        effects.extend(self.reconcile_live_activity(prev_alert));
        effects
    }

    fn on_battery_alert(&mut self, active: bool) -> Effects<PlatformCommand> {
        let prev_alert = self.battery.has_active_alert();
        let deadline = self.battery.on_manual_alert_changed(active);
        self.apply_alert_deadline(deadline);
        let mut effects = Effects::none();
        if prev_alert != self.battery.has_active_alert() {
            effects.extend(self.reconcile_live_activity(prev_alert));
        }
        effects
    }

    fn on_battery_updated(
        &mut self,
        snapshot: Option<BatterySnapshot>,
    ) -> Effects<PlatformCommand> {
        let prev_alert = self.battery.has_active_alert();
        let deadline = self.battery.on_updated(snapshot);
        self.apply_alert_deadline(deadline);
        let mut effects = Effects::none();
        effects.extend(self.reconcile_live_activity(prev_alert));
        effects
    }

    fn on_low_power_mode(&mut self, enabled: bool) -> Effects<PlatformCommand> {
        self.battery.on_low_power_mode_changed(enabled);
        Effects::none()
    }

    fn reconcile_live_activity(&mut self, prev_alert: bool) -> Effects<PlatformCommand> {
        if self.display_suspended {
            // A suspended notch has no surface to show a transient on. Drop the alert and its
            // dismiss deadline instead of waking a display-less app for them.
            let mut effects = Effects::none();
            effects.extend(self.dismiss_battery_alert());
            effects.extend(self.cancel_media_pause_grace());
            return effects;
        }
        if self.should_show_compact_pill() {
            match self.phase {
                NotchPhase::WarmDormant | NotchPhase::DeepDormant => self.enter_compact_pill(),
                NotchPhase::CompactPill => {
                    if self.battery.has_active_alert() != prev_alert {
                        let (width, height) = self.compact_pill_canvas_size();
                        Effects::one(PlatformCommand::ResizeOverlay { width, height })
                    } else {
                        Effects::none()
                    }
                }
                NotchPhase::ExpandedNotch => Effects::none(),
            }
        } else {
            // Nothing is visible and no automatic reveal can happen: a pause grace would only
            // wake the app for a transition it cannot show.
            let mut effects = if self.phase != NotchPhase::ExpandedNotch {
                let mut effects = Effects::none();
                effects.extend(self.cancel_media_pause_grace());
                effects.extend(self.dismiss_battery_alert());
                effects
            } else {
                Effects::none()
            };
            if self.phase == NotchPhase::CompactPill {
                effects.extend(self.enter_warm_dormant());
            }
            effects
        }
    }

    fn on_close_fence(&mut self, fenced: bool) -> Effects<PlatformCommand> {
        if self.display_suspended {
            return Effects::none();
        }
        let was_fenced = self.holds.contains(RevealHolds::CLOSE_FENCE);
        if was_fenced == fenced {
            return Effects::none();
        }
        if fenced {
            self.holds.insert(RevealHolds::CLOSE_FENCE);
        } else {
            self.holds.remove(RevealHolds::CLOSE_FENCE);
        }
        if self.phase != NotchPhase::ExpandedNotch {
            return Effects::none();
        }
        if self.is_close_fenced() {
            self.cancel_hover_leave()
        } else {
            self.maybe_schedule_collapse()
        }
    }

    fn on_system_will_sleep(&mut self, now: f64) -> Effects<PlatformCommand> {
        let phase_before = self.phase;
        let had_pending_timers = self.has_pending_timers();
        let deep_dormant_pending = self.deadlines.is_armed(TimerKind::DeepDormant)
            || self.phase == NotchPhase::ExpandedNotch;
        let already_asleep = self.power.record_will_sleep(now, deep_dormant_pending);
        crate::diag::event(Level::Info, "power.will_sleep")
            .field("phase", phase_before.label())
            .field("had_pending_timers", had_pending_timers)
            .field("already_asleep", already_asleep)
            .emit();
        if already_asleep {
            return Effects::none();
        }

        // Quiesce every pending deadline so nothing misfires mid-sleep.
        let mut effects = self.cancel_all_timers();
        effects.extend(self.cancel_calendar_midnight());
        if self.deadlines.is_armed(TimerKind::MediaPauseIdleGrace) {
            effects.extend(self.cancel_media_pause_grace());
            if self
                .media
                .track()
                .is_some_and(|track| track.playback_state != PlaybackState::Playing)
            {
                self.media_active = false;
            }
        }
        effects.extend(self.dismiss_battery_alert());

        // Clear transient pointer/drag/share holds and disarm passive wake while asleep.
        self.holds = RevealHolds::NONE;
        self.pointer = PointerPresence::Outside;
        self.drop.clear();
        self.pending_airdrop_drop = None;
        effects.extend(self.share.cancel_active());
        effects.extend(self.unregister_shelf_paste_shortcut());
        effects.push(PlatformCommand::ReleaseOverlayKeys);
        effects.push(PlatformCommand::SetPassiveEdgeFocus(None));
        effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: false });

        match self.phase {
            NotchPhase::ExpandedNotch => {
                self.calendar.on_notch_collapsed();
                self.share.clear_transient_on_collapse();
                self.surface_state = SurfaceState::Released;
                effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
                if self.display_suspended {
                    self.phase = NotchPhase::DeepDormant;
                    effects.push(PlatformCommand::ParkGpuSurface);
                } else {
                    self.phase = NotchPhase::WarmDormant;
                    effects.push(PlatformCommand::ReleaseGpuSurface);
                }
            }
            NotchPhase::CompactPill => {
                self.surface_state = SurfaceState::Released;
                effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
                if self.display_suspended {
                    self.phase = NotchPhase::DeepDormant;
                    effects.push(PlatformCommand::ParkGpuSurface);
                } else {
                    self.phase = NotchPhase::WarmDormant;
                    effects.push(PlatformCommand::ReleaseGpuSurface);
                }
            }
            NotchPhase::WarmDormant => {
                if self.surface_state != SurfaceState::Released {
                    self.surface_state = SurfaceState::Released;
                    effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
                    effects.push(PlatformCommand::ReleaseGpuSurface);
                }
            }
            NotchPhase::DeepDormant => {
                effects.extend(self.park_prewarmed_surface());
            }
        }
        effects
    }

    fn on_system_did_wake(&mut self, now: f64, wall_epoch_secs: i64) -> Effects<PlatformCommand> {
        if self.power.should_deduplicate_wake(now) {
            let outcome = WakeResyncOutcome {
                reason: ResyncReason::Wake,
                phase_before: self.phase,
                phase_after: self.phase,
                cleared_deadlines: 0,
                calendar_refreshed: false,
                media_probed: false,
                displays_reconciled: false,
                deduplicated: true,
            };
            self.power.record_wake_outcome(Some(now), outcome);
            Self::log_wake_resync(outcome);
            return Effects::none();
        }
        self.execute_resync(ResyncReason::Wake, Some(now), Some(wall_epoch_secs))
    }

    fn execute_resync(
        &mut self,
        reason: ResyncReason,
        now: Option<f64>,
        _wall_epoch_secs: Option<i64>,
    ) -> Effects<PlatformCommand> {
        let phase_before = self.phase;
        let mut effects = Effects::none();
        let mut cleared_deadlines: u32 = 0;

        let deep_dormant_pending = self.deadlines.is_armed(TimerKind::DeepDormant);
        if self.deadlines.is_armed(TimerKind::HoverEnter) {
            cleared_deadlines = cleared_deadlines.saturating_add(1);
            effects.extend(self.cancel_hover_enter());
        }
        if self.deadlines.is_armed(TimerKind::SyntheticHoverEnter) {
            cleared_deadlines = cleared_deadlines.saturating_add(1);
            effects.extend(self.cancel_synthetic_hover());
        }
        if self.deadlines.is_armed(TimerKind::HoverLeave) {
            cleared_deadlines = cleared_deadlines.saturating_add(1);
            effects.extend(self.cancel_hover_leave());
        }
        if deep_dormant_pending {
            cleared_deadlines = cleared_deadlines.saturating_add(1);
            effects.extend(self.cancel_deep_dormant());
        }
        if self.deadlines.is_armed(TimerKind::GpuRelease) {
            cleared_deadlines = cleared_deadlines.saturating_add(1);
            effects.extend(self.cancel_gpu_release());
        }
        if self.deadlines.is_armed(TimerKind::PreviewToggle) {
            cleared_deadlines = cleared_deadlines.saturating_add(1);
            effects.extend(self.cancel_preview());
        }
        if self.deadlines.is_armed(TimerKind::CalendarMidnightRollover) {
            cleared_deadlines = cleared_deadlines.saturating_add(1);
            effects.extend(self.cancel_calendar_midnight());
        }
        if self.deadlines.is_armed(TimerKind::MediaPauseIdleGrace) {
            cleared_deadlines = cleared_deadlines.saturating_add(1);
            effects.extend(self.cancel_media_pause_grace());
            if self
                .media
                .track()
                .is_some_and(|track| track.playback_state != PlaybackState::Playing)
            {
                self.media_active = false;
            }
        }
        if self.deadlines.is_armed(TimerKind::BatteryAlertDismiss)
            || self.battery.has_active_alert()
        {
            if self.deadlines.is_armed(TimerKind::BatteryAlertDismiss) {
                cleared_deadlines = cleared_deadlines.saturating_add(1);
            }
            effects.extend(self.dismiss_battery_alert());
        }

        // Clear stale pointer/drag/share/prewarm holds from before sleep.
        self.holds = RevealHolds::NONE;
        self.pointer = PointerPresence::Outside;
        self.drop.clear();
        self.pending_airdrop_drop = None;
        effects.extend(self.share.cancel_active());
        effects.extend(self.park_prewarmed_surface());
        effects.extend(self.unregister_shelf_paste_shortcut());

        let sleep_window = self.power.consume_sleep_window(now);
        let (deep_dormant_due, remaining_deep_dormant) = match sleep_window {
            Some((elapsed, was_pending)) => {
                let armed = was_pending || deep_dormant_pending;
                if !armed {
                    (false, None)
                } else if self.config.deep_dormant_timeout.is_zero()
                    || elapsed >= self.config.deep_dormant_timeout
                {
                    (true, None)
                } else {
                    (
                        false,
                        Some(self.config.deep_dormant_timeout.saturating_sub(elapsed)),
                    )
                }
            }
            // Without an explicit sleep start timestamp, any pending deep-dormant deadline is
            // treated as overdue so no stale deadline survives wake.
            None => (deep_dormant_pending, None),
        };

        // Reconcile phase and retained surface consistency.
        if self.display_suspended {
            if self.phase != NotchPhase::DeepDormant
                || !matches!(self.surface_state, SurfaceState::Released)
            {
                effects.extend(self.enter_suspended());
            }
        } else if self.phase == NotchPhase::ExpandedNotch {
            effects.extend(self.collapse_from_expanded());
            if self.phase == NotchPhase::WarmDormant && deep_dormant_due {
                effects.extend(self.enter_deep_dormant(false));
            }
        } else if self.should_show_compact_pill() {
            effects.extend(self.enter_compact_pill());
        } else if self.phase == NotchPhase::DeepDormant || deep_dormant_due {
            if self.phase != NotchPhase::DeepDormant
                || !matches!(self.surface_state, SurfaceState::Released)
            {
                effects.extend(self.enter_deep_dormant(true));
            } else {
                effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
                effects.push(PlatformCommand::SetPassiveEdgeFocus(None));
                effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: true });
            }
        } else {
            self.phase = NotchPhase::WarmDormant;
            effects.push(PlatformCommand::ReleaseOverlayKeys);
            effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
            if self.surface_state != SurfaceState::Released {
                self.surface_state = SurfaceState::Released;
                effects.push(PlatformCommand::ReleaseGpuSurface);
            }
            effects.push(PlatformCommand::SetPassiveEdgeFocus(None));
            effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: true });
            if !self.settings_open {
                if let Some(remaining) = remaining_deep_dormant {
                    self.deadlines
                        .arm(TimerKind::DeepDormant, self.now.saturating_add(remaining));
                } else if self.config.deep_dormant_timeout.is_zero() {
                    effects.extend(self.enter_deep_dormant(false));
                }
            }
        }

        // 1. Calendar refresh: force day/midnight & current-week recheck if authorized, or
        //    recheck TCC if initialized without access. Never touch EventKit when disabled.
        let mut calendar_refreshed = false;
        if self.calendar.is_enabled() {
            match self.calendar.auth_status() {
                CalendarAuthStatus::Authorized => {
                    self.calendar.on_notch_collapsed();
                    effects.push(PlatformCommand::RefreshCalendar {
                        week: CalendarWeekRequest::Today,
                    });
                    calendar_refreshed = true;
                }
                CalendarAuthStatus::NotDetermined | CalendarAuthStatus::Denied
                    if self.calendar.is_initialized() =>
                {
                    effects.push(PlatformCommand::RecheckCalendarAuth);
                }
                CalendarAuthStatus::NotDetermined
                | CalendarAuthStatus::Denied
                | CalendarAuthStatus::Disabled => {}
            }
        }

        // 2. Media probe: re-anchor playback clock & active source after sleep.
        effects.push(PlatformCommand::ProbeMediaNowPlaying);
        let media_probed = true;

        // 3. Display reconciliation: re-pin target display and re-read displays + fullscreen.
        if let Some(active) = self.display_world.active_display()
            && !self.display_suspended
        {
            effects.push(PlatformCommand::SetOverlayDisplay {
                display_id: Some(active.display_id),
            });
        }
        effects.push(PlatformCommand::ReconcileDisplays);
        let displays_reconciled = true;

        let outcome = WakeResyncOutcome {
            reason,
            phase_before,
            phase_after: self.phase,
            cleared_deadlines,
            calendar_refreshed,
            media_probed,
            displays_reconciled,
            deduplicated: false,
        };
        self.power.record_wake_outcome(now, outcome);
        Self::log_wake_resync(outcome);
        effects
    }

    fn log_wake_resync(outcome: WakeResyncOutcome) {
        crate::diag::event(Level::Info, "power.wake_resync")
            .field("reason", outcome.reason.label())
            .field("phase_before", outcome.phase_before.label())
            .field("phase_after", outcome.phase_after.label())
            .field("cleared_deadlines", outcome.cleared_deadlines)
            .field("calendar_refreshed", outcome.calendar_refreshed)
            .field("media_probed", outcome.media_probed)
            .field("displays_reconciled", outcome.displays_reconciled)
            .field("deduplicated", outcome.deduplicated)
            .emit();
    }

    fn on_force_deep_dormant(&mut self) -> Effects<PlatformCommand> {
        self.calendar.on_notch_collapsed();
        self.clear_hover_holds();
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        // Same rule as an explicit dismiss: only a pointer that is still on the notch needs a
        // fence. "Park now" runs from Settings, where the cursor is over the Settings window.
        self.fence_pointer_if_inside();
        self.drop.clear();
        self.pending_airdrop_drop = None;
        self.holds.remove(RevealHolds::CLOSE_FENCE);
        let mut effects = self.share.cancel_active();
        effects.extend(self.dismiss_battery_alert());
        if self.phase == NotchPhase::DeepDormant {
            effects.extend(self.cancel_all_timers());
            effects.extend(self.park_prewarmed_surface());
            let _ = self.shelf.clear_thumbnails();
            self.media.on_deep_dormant();
            effects.push(PlatformCommand::TrimEphemeralCaches);
            effects
        } else {
            let needs_input_reset = self.phase.is_visible();
            effects.extend(self.enter_deep_dormant(needs_input_reset));
            effects
        }
    }

    /// Settings opened: the notch is not in use, so release its Rune device and suspend the
    /// hover wake. A live compact pill (music/battery) is the app's live activity and keeps
    /// drawing; only an idle notch gives its GPU back. The next hover or explicit reveal
    /// recreates the device.
    fn on_settings_opened(&mut self) -> Effects<PlatformCommand> {
        if self.settings_open {
            return Effects::none();
        }
        self.settings_open = true;
        crate::diag::event(Level::Info, "settings.open")
            .field("phase", format_args!("{:?}", self.phase))
            .emit();
        self.holds = RevealHolds::NONE;
        self.pointer = PointerPresence::Outside;
        // Settings hides an expanded notch, which is a collapse for calendar navigation.
        self.calendar.on_notch_collapsed();
        let active_pill = self.phase == NotchPhase::CompactPill && self.should_show_compact_pill();
        let mut effects = self.cancel_hover_enter();
        effects.extend(self.cancel_synthetic_hover());
        effects.extend(self.cancel_hover_leave());
        // The active pill stays visible; its device is in use. Settings is frontmost, so no
        // hover wake may expand the notch over it.
        effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: false });
        effects.push(PlatformCommand::SetPassiveEdgeFocus(None));
        if active_pill {
            return effects;
        }
        // Hiding is order-independent: a live surface is released (`ReleaseGpuSurface` hides
        // the panel and drops the surface, renderer and device) even if the notch was expanded.
        // A suspended/deep notch is already Released and must stay in DeepDormant (03-F3).
        let keep_deep_dormant = self.phase == NotchPhase::DeepDormant || self.display_suspended;
        let release_surface = !matches!(self.surface_state, SurfaceState::Released);
        self.phase = if keep_deep_dormant {
            NotchPhase::DeepDormant
        } else {
            NotchPhase::WarmDormant
        };
        self.surface_state = SurfaceState::Released;
        effects.extend(self.cancel_all_timers());
        effects.extend(self.share.cancel_active());
        self.drop.clear();
        self.pending_airdrop_drop = None;
        let _ = self.shelf.clear_thumbnails();
        effects.extend(self.unregister_shelf_paste_shortcut());
        effects.push(PlatformCommand::ReleaseOverlayKeys);
        effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
        if release_surface {
            effects.push(PlatformCommand::ReleaseGpuSurface);
        }
        effects
    }

    /// Settings closed: arm the hover wake again. A prewarm left over from before the open is
    /// parked; the next reveal prewarms a fresh device.
    fn on_settings_closed(&mut self) -> Effects<PlatformCommand> {
        if !self.settings_open {
            return Effects::none();
        }
        self.settings_open = false;
        crate::diag::event(Level::Info, "settings.close")
            .field("phase", format_args!("{:?}", self.phase))
            .emit();
        // The notch could not be interacted with while Settings was frontmost, so a fence set
        // by Preview or "Park now" inside Settings is stale: the next deliberate hover opens.
        self.clear_dismissal_fence();
        // A running preview's one-shot deadline is the only record that the reveal was
        // temporary. Closing Settings drops that deadline, so end the reveal through the
        // ordinary collapse path; otherwise the notch stays ExpandedNotch with no deadline at
        // all (03-F2). A real hold (drag, share sheet) still owns the notch and keeps the
        // usual user rules.
        let preview_was_running = self.deadlines.is_armed(TimerKind::PreviewToggle);
        let mut effects = self.cancel_preview();
        effects.extend(self.park_prewarmed_surface());
        if self.display_suspended
            && (self.phase != NotchPhase::DeepDormant
                || !matches!(self.surface_state, SurfaceState::Released))
        {
            effects.extend(self.enter_suspended());
        }
        if !self.display_suspended {
            if matches!(
                self.phase,
                NotchPhase::WarmDormant | NotchPhase::DeepDormant | NotchPhase::CompactPill
            ) {
                effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: true });
            }
            if self.phase == NotchPhase::CompactPill {
                // Restore the wider pill focus the open cleared, so its wings hover again.
                effects.push(PlatformCommand::SetPassiveEdgeFocus(
                    self.compact_pill_focus_rect(),
                ));
            }
        }
        if preview_was_running
            && self.phase == NotchPhase::ExpandedNotch
            && !self.is_hovered()
            && !self.drop.is_active()
            && !self.is_close_fenced()
        {
            effects.extend(self.collapse_from_expanded());
        }
        // The open canceled the deep-dormant deadline. Re-arm it from the same quiet state so
        // the notch keeps its ordinary cache-trimming schedule after Settings closes. A
        // display-suspended notch stays deep with zero timers (03-F3).
        if !self.display_suspended
            && self.phase == NotchPhase::WarmDormant
            && !self.is_hovered()
            && !self.drop.is_active()
            && !self.deadlines.is_armed(TimerKind::DeepDormant)
        {
            effects.extend(self.arm_deep_dormant());
        }
        effects
    }

    fn on_tray_action(&mut self, action: TrayAction) -> Effects<PlatformCommand> {
        match action {
            TrayAction::ToggleGlance => self.on_toggle(),
            TrayAction::OpenSettings => Effects::one(PlatformCommand::OpenSettings {
                tab: SettingsTab::General,
            }),
            TrayAction::OpenMemoryMonitor => Effects::one(PlatformCommand::OpenSettings {
                tab: SettingsTab::MemoryAndPerformance,
            }),
            TrayAction::ToggleExcludeFromCapture => {
                let excluded = !self.app_config.exclude_from_capture;
                self.app_config.exclude_from_capture = excluded;
                Effects::two(
                    PlatformCommand::SetExcludeFromCapture { excluded },
                    PlatformCommand::SaveConfig(Box::new(self.app_config.clone())),
                )
            }
            TrayAction::Quit => {
                let mut effects = self.cancel_all_timers();
                effects.extend(self.cancel_calendar_midnight());
                effects.extend(self.cancel_media_pause_grace());
                effects.extend(self.cancel_battery_alert_dismiss());
                effects.extend(self.share.cancel_active());
                effects.extend(self.unregister_shelf_paste_shortcut());
                effects.push(PlatformCommand::QuitApp);
                effects
            }
        }
    }

    fn on_config_updated(&mut self, next: AppConfig) -> Effects<PlatformCommand> {
        let changes = self.app_config.diff(&next);
        if changes.is_empty() {
            return Effects::none();
        }

        let changed = |id: SettingId| changes.iter().any(|entry| entry.id == id);
        let exclude_changed = changed(SettingId::ExcludeFromCapture);
        let tray_visible_changed = changed(SettingId::ShowMenuBarIcon);
        let calendar_changed = changed(SettingId::CalendarEnabled);
        let media_remote_changed = changed(SettingId::UniversalMediaRemote);
        let hover_changed = changed(SettingId::HoverDelayMs);
        let leave_changed = changed(SettingId::LeaveDelayMs);
        let deep_dormant_changed = changed(SettingId::DeepDormantSecs);
        let display_pref_changed =
            changed(SettingId::PreferredDisplayUuid) || changed(SettingId::AutoSwitchDisplay);
        let fullscreen_policy_changed = changed(SettingId::FullscreenAutoHide);
        let compact_layout_changed = changed(SettingId::CompactPillLayout);
        let prev_alert = self.battery.has_active_alert();
        let excluded = next.exclude_from_capture;
        let visible = next.show_menu_bar_icon;
        let calendar_enabled = next.calendar_enabled;
        let universal_media_remote = next.universal_media_remote;
        let prev_deep_timeout = self.config.deep_dormant_timeout;

        if hover_changed {
            self.config.hover_delay = Duration::from_millis(next.hover_delay_ms);
        }
        if leave_changed {
            self.config.leave_delay = Duration::from_millis(next.leave_delay_ms);
        }
        if deep_dormant_changed {
            self.config.deep_dormant_timeout = next.deep_dormant_timeout();
        }
        self.app_config = next;

        let mut effects = Effects::none();
        if exclude_changed {
            effects.push(PlatformCommand::SetExcludeFromCapture { excluded });
        }
        if tray_visible_changed {
            effects.push(PlatformCommand::SetMenuBarIconVisible { visible });
        }
        if calendar_changed {
            crate::diag::event(Level::Info, "calendar.persist_enabled")
                .field("enabled", calendar_enabled)
                .field("via", "settings")
                .emit();
            effects.extend(
                self.calendar
                    .set_enabled(calendar_enabled, self.is_expanded()),
            );
            if !calendar_enabled {
                effects.extend(self.cancel_calendar_midnight());
            }
        }
        if media_remote_changed {
            let prev_auto_hidden = self.is_fullscreen_auto_hidden();
            let transition = self
                .media
                .set_universal_media_remote(universal_media_remote, self.media_active);
            let active_changed = self.media_active != transition.active;
            self.media_active = transition.active;
            effects.extend(transition.effects);
            self.apply_pause_grace(transition.pause_grace);
            if active_changed || self.is_fullscreen_auto_hidden() != prev_auto_hidden {
                effects.extend(self.reconcile_live_activity(prev_alert));
            }
        }
        if deep_dormant_changed {
            effects.extend(self.reschedule_deep_dormant_if_needed(prev_deep_timeout));
        }
        if display_pref_changed && !self.display_world.displays().is_empty() {
            effects.extend(self.reconcile_display_selection(false));
        }
        if fullscreen_policy_changed {
            effects.extend(self.reconcile_live_activity(prev_alert));
        }
        if compact_layout_changed {
            effects.extend(self.reconcile_live_activity(prev_alert));
            // Full and minimal have different visible widths, so the passive hover band and
            // click-through boundary must follow the new pill shape immediately.
            if self.phase == NotchPhase::CompactPill {
                effects.push(PlatformCommand::SetPassiveEdgeFocus(
                    self.compact_pill_focus_rect(),
                ));
            }
        }
        effects.push(PlatformCommand::SaveConfig(Box::new(
            self.app_config.clone(),
        )));
        effects
    }

    fn fire_deadline(&mut self, kind: TimerKind) -> Effects<PlatformCommand> {
        match kind {
            TimerKind::HoverEnter => {
                if self.phase != NotchPhase::ExpandedNotch && self.is_hovered() {
                    self.expand()
                } else {
                    Effects::none()
                }
            }
            TimerKind::SyntheticHoverEnter => {
                if !self.has_dismissal_fence() && !self.is_hovered() && !self.phase.is_expanded() {
                    self.on_pointer_entered()
                } else {
                    let reason = if self.has_dismissal_fence() {
                        "dismissal-fence"
                    } else if self.is_hovered() {
                        "already-hovered"
                    } else if self.phase.is_expanded() {
                        "expanded"
                    } else {
                        "stale"
                    };
                    Effects::one(hover_trace("synthetic", "suppress", reason))
                }
            }
            TimerKind::HoverLeave => {
                if self.phase == NotchPhase::ExpandedNotch
                    && !self.is_hovered()
                    && !self.drop.is_active()
                    && !self.is_close_fenced()
                {
                    self.collapse_from_expanded()
                } else {
                    Effects::none()
                }
            }
            TimerKind::DeepDormant => {
                if self.phase == NotchPhase::WarmDormant
                    && !self.should_show_compact_pill()
                    && !self.is_hovered()
                    && !self.drop.is_active()
                {
                    self.enter_deep_dormant(false)
                } else {
                    Effects::none()
                }
            }
            TimerKind::GpuRelease => {
                if self.phase == NotchPhase::WarmDormant
                    && !self.should_show_compact_pill()
                    && !self.is_hovered()
                    && !self.drop.is_active()
                    && !self.display_suspended
                {
                    self.surface_state = SurfaceState::Released;
                    Effects::one(PlatformCommand::ReleaseGpuSurface)
                } else {
                    Effects::none()
                }
            }
            TimerKind::CalendarMidnightRollover => self.calendar.on_midnight_fired(),
            TimerKind::MediaPauseIdleGrace => {
                if self.media.on_pause_grace_fired() {
                    self.on_media_activity(false)
                } else {
                    Effects::none()
                }
            }
            TimerKind::BatteryAlertDismiss => {
                let prev_alert = self.battery.has_active_alert();
                if self.battery.on_dismiss_timer_fired() {
                    self.reconcile_live_activity(prev_alert)
                } else {
                    Effects::none()
                }
            }
            TimerKind::PreviewToggle => {
                if self.phase != NotchPhase::ExpandedNotch {
                    return Effects::none();
                }
                self.clear_hover_holds();
                self.holds.remove(RevealHolds::EXPLICIT_OPEN);
                self.fence_pointer_if_inside();
                let mut effects = self.share.cancel_active();
                effects.extend(self.collapse_from_expanded());
                effects
            }
        }
    }

    fn apply_pause_grace(&mut self, action: PauseGraceAction) {
        match action {
            PauseGraceAction::Keep => {}
            PauseGraceAction::ArmIfUnarmed => {
                let grace = self.media.pause_idle_grace();
                if !grace.is_zero() && !self.deadlines.is_armed(TimerKind::MediaPauseIdleGrace) {
                    self.deadlines.arm(
                        TimerKind::MediaPauseIdleGrace,
                        self.now.saturating_add(grace),
                    );
                }
            }
            PauseGraceAction::Cancel => {
                self.deadlines.cancel(TimerKind::MediaPauseIdleGrace);
            }
        }
    }

    fn apply_alert_deadline(&mut self, action: AlertDeadline) {
        match action {
            AlertDeadline::Keep => {}
            AlertDeadline::Arm(duration) => {
                if duration.is_zero() {
                    self.deadlines.cancel(TimerKind::BatteryAlertDismiss);
                } else {
                    self.deadlines.arm(
                        TimerKind::BatteryAlertDismiss,
                        self.now.saturating_add(duration),
                    );
                }
            }
            AlertDeadline::Cancel => {
                self.deadlines.cancel(TimerKind::BatteryAlertDismiss);
            }
        }
    }

    fn cancel_calendar_midnight(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::CalendarMidnightRollover);
        Effects::none()
    }

    fn cancel_media_pause_grace(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::MediaPauseIdleGrace);
        Effects::none()
    }

    fn cancel_battery_alert_dismiss(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::BatteryAlertDismiss);
        Effects::none()
    }

    fn dismiss_battery_alert(&mut self) -> Effects<PlatformCommand> {
        let _ = self.battery.dismiss_alert();
        self.deadlines.cancel(TimerKind::BatteryAlertDismiss);
        Effects::none()
    }

    fn maybe_schedule_collapse(&mut self) -> Effects<PlatformCommand> {
        let blocking = RevealHolds::POINTER
            .union(RevealHolds::STAGED_CONFIRMATION)
            .union(RevealHolds::DROP)
            .union(RevealHolds::CLOSE_FENCE)
            .union(RevealHolds::SHARE_ACTIVE);
        if self.reveal_holds().intersects(blocking) {
            return Effects::none();
        }
        if self.config.leave_delay.is_zero() {
            self.collapse_from_expanded()
        } else {
            self.deadlines.arm(
                TimerKind::HoverLeave,
                self.now.saturating_add(self.config.leave_delay),
            );
            Effects::none()
        }
    }

    fn expand(&mut self) -> Effects<PlatformCommand> {
        let mut effects = self.cancel_all_timers();
        self.clear_dismissal_fence();
        self.surface_state = SurfaceState::Live;
        self.phase = NotchPhase::ExpandedNotch;
        // Pointer presence in the expanded notch owns the scoped `Cmd+V` through the explicit
        // pointer hold, even when the reveal itself came from the tray or a preview.
        if self.is_pointer_inside() {
            self.holds.insert(RevealHolds::POINTER);
            self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        }
        let (width, height) = NotchDimensions::overlay_canvas_size();
        effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: false });
        effects.push(PlatformCommand::SetPassiveEdgeFocus(None));
        effects.push(PlatformCommand::ResizeOverlay { width, height });
        effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::Regions));
        effects.push(PlatformCommand::ShowOverlay);
        if self.reveal_holds().contains(RevealHolds::POINTER) {
            effects.extend(self.register_shelf_paste_shortcut());
        }
        // A hover/automatic reveal is mouse-only: never take the keyboard from the app the
        // user is typing in. The Shelf tab (and Shelf item clicks) request keys explicitly.
        // Probe only when no healthy native source is playing and MediaRemote is not already
        // playing; event-driven helper policy (#134).
        let media_remote_playing = self.media.track().is_some_and(|track| {
            track.provider == MediaProvider::MediaRemote
                && track.playback_state == PlaybackState::Playing
        });
        if !self.media.has_live_native_source() && !media_remote_playing {
            effects.push(PlatformCommand::ProbeMediaNowPlaying);
        }
        effects.extend(self.calendar.on_notch_expanded());
        if self.active_tab == NotchTab::Shelf {
            effects.extend(self.shelf.request_visible_thumbnails());
        }
        // A drop that arrived before the expanded layout existed is applied only now, after
        // the resize/show commands above, so its native sheet anchors to the visible overlay.
        if let Some(paths) = self.pending_airdrop_drop.take() {
            effects.extend(self.begin_airdrop_drop_share(paths));
        }
        effects
    }

    /// Claims the scoped `Cmd+V` shortcut once. Duplicate requests are silent so a re-entered
    /// hover or a second expand command cannot churn the native registration.
    fn register_shelf_paste_shortcut(&mut self) -> Effects<PlatformCommand> {
        if self.shelf_paste_shortcut_registered {
            return Effects::none();
        }
        self.shelf_paste_shortcut_registered = true;
        Effects::one(PlatformCommand::SetShelfPasteShortcut { enabled: true })
    }

    /// Releases the scoped shortcut once; safe to call from every terminal transition.
    fn unregister_shelf_paste_shortcut(&mut self) -> Effects<PlatformCommand> {
        if !self.shelf_paste_shortcut_registered {
            return Effects::none();
        }
        self.shelf_paste_shortcut_registered = false;
        Effects::one(PlatformCommand::SetShelfPasteShortcut { enabled: false })
    }

    /// The single hover-scoped invariant: only an expanded notch whose reveal is held by the
    /// explicit [`RevealHolds::POINTER`] hold owns `Cmd+V`. Every transition that can change
    /// either half calls this.
    fn sync_shelf_paste_shortcut(&mut self) -> Effects<PlatformCommand> {
        if self.phase == NotchPhase::ExpandedNotch
            && self.reveal_holds().contains(RevealHolds::POINTER)
        {
            self.register_shelf_paste_shortcut()
        } else {
            self.unregister_shelf_paste_shortcut()
        }
    }

    fn collapse_from_expanded(&mut self) -> Effects<PlatformCommand> {
        self.calendar.on_notch_collapsed();
        self.share.clear_transient_on_collapse();
        if self.display_suspended {
            self.enter_suspended()
        } else if self.should_show_compact_pill() {
            self.enter_compact_pill()
        } else {
            self.enter_warm_dormant()
        }
    }

    /// Exact screen rect of the visible compact pill for passive hover and click-through.
    fn compact_pill_focus_rect(&self) -> Option<Rect> {
        // The battery alert keeps the full pill's hit shape; only the music pill follows the
        // user's compact-layout preference.
        let layout = if self.battery.has_active_alert() {
            CompactPillLayout::Full
        } else {
            self.app_config.compact_pill_layout
        };
        self.display_world.compact_pill_focus_rect(layout)
    }

    fn enter_compact_pill(&mut self) -> Effects<PlatformCommand> {
        let mut effects = self.cancel_deep_dormant();
        effects.extend(self.cancel_gpu_release());
        effects.extend(self.cancel_hover_leave());
        effects.extend(self.cancel_hover_enter());
        effects.extend(self.cancel_synthetic_hover());
        effects.extend(self.cancel_preview());
        self.clear_hover_holds();
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        self.surface_state = SurfaceState::Live;
        self.phase = NotchPhase::CompactPill;
        let (width, height) = self.compact_pill_canvas_size();
        effects.extend(self.unregister_shelf_paste_shortcut());
        effects.push(PlatformCommand::ReleaseOverlayKeys);
        // The compact pill is passive while the pointer is away: the native monitor owns
        // hover anywhere on its 460 pt shape, so Rune's 120 Hz Regions poll never runs on an
        // idle playing pill. While the pointer is inside, Regions is armed so a click is
        // consumed by Glance instead of falling through to the app underneath.
        effects.push(PlatformCommand::SetPassiveEdgeFocus(
            self.compact_pill_focus_rect(),
        ));
        effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: true });
        effects.push(PlatformCommand::SetOverlayInput(
            if self.is_pointer_inside() {
                OverlayInputMode::Regions
            } else {
                OverlayInputMode::None
            },
        ));
        effects.push(PlatformCommand::ResizeOverlay { width, height });
        effects.push(PlatformCommand::ShowOverlay);
        effects
    }

    fn enter_warm_dormant(&mut self) -> Effects<PlatformCommand> {
        let mut effects = self.cancel_hover_leave();
        effects.extend(self.cancel_deep_dormant());
        effects.extend(self.cancel_gpu_release());
        effects.extend(self.cancel_synthetic_hover());
        effects.extend(self.cancel_preview());
        self.clear_hover_holds();
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        effects.extend(self.cancel_hover_enter());

        if !self.is_hovered()
            && !self.drop.is_active()
            && self.config.deep_dormant_timeout.is_zero()
        {
            effects.extend(self.enter_deep_dormant(true));
            return effects;
        }

        self.phase = NotchPhase::WarmDormant;
        // `EnterWarmDormant` keeps or recreates the retained surface, so a release that fired
        // while the collapse was animating is no longer true.
        self.surface_state = SurfaceState::Live;
        let (width, height) = NotchDimensions::warm_dormant_canvas_size();
        effects.extend(self.unregister_shelf_paste_shortcut());
        effects.push(PlatformCommand::ReleaseOverlayKeys);
        effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
        effects.push(PlatformCommand::ResizeOverlay { width, height });
        effects.push(PlatformCommand::EnterWarmDormant);
        effects.push(PlatformCommand::SetPassiveEdgeFocus(None));
        effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: true });
        if !self.is_hovered() && !self.drop.is_active() {
            effects.extend(self.arm_deep_dormant());
        }
        effects
    }

    fn enter_deep_dormant(&mut self, reset_overlay_input: bool) -> Effects<PlatformCommand> {
        let mut effects = self.cancel_all_timers();
        self.phase = NotchPhase::DeepDormant;
        self.clear_hover_holds();
        self.holds.remove(RevealHolds::EXPLICIT_OPEN);
        self.surface_state = SurfaceState::Released;
        let _ = self.shelf.clear_thumbnails();
        self.media.on_deep_dormant();
        effects.extend(self.cancel_media_pause_grace());
        effects.extend(self.dismiss_battery_alert());
        if reset_overlay_input {
            effects.push(PlatformCommand::SetOverlayInput(OverlayInputMode::None));
        }
        effects.extend(self.unregister_shelf_paste_shortcut());
        effects.push(PlatformCommand::ReleaseOverlayKeys);
        effects.push(PlatformCommand::ParkGpuSurface);
        effects.push(PlatformCommand::TrimEphemeralCaches);
        effects.push(PlatformCommand::SetPassiveEdgeFocus(None));
        effects.push(PlatformCommand::SetPassiveEdgeMonitor { enabled: true });
        effects
    }

    /// Warms the overlay surface before a hover/expand can show content.
    ///
    /// Only Deep Dormant has no surface; Warm Dormant retains one and Compact Pill is already
    /// visible. `require_hover_delay` is false for the synthetic wake-armed path, whose own
    /// debounce already provides lead time even when the hover delay is zero.
    fn prewarm_for_wake(&mut self, require_hover_delay: bool) -> Effects<PlatformCommand> {
        // Settings is frontmost: no hover wake is armed, and an in-flight one must not
        // recreate the device behind it. Full-screen auto-hide is not consulted: it suppresses
        // only the automatic pill, while a deliberate hover must still get a live surface.
        let Some(block_reason) = self.hover_wake_block_reason() else {
            return self.prewarm_for_wake_surface(require_hover_delay);
        };
        Effects::one(hover_trace("prewarm", "suppress", block_reason))
    }

    fn prewarm_for_wake_surface(&mut self, require_hover_delay: bool) -> Effects<PlatformCommand> {
        let released_warm =
            self.phase == NotchPhase::WarmDormant && self.surface_state == SurfaceState::Released;
        if (self.phase != NotchPhase::DeepDormant && !released_warm)
            || matches!(self.surface_state, SurfaceState::Prewarmed)
            || (require_hover_delay && self.config.hover_delay.is_zero())
        {
            return Effects::none();
        }
        self.surface_state = SurfaceState::Prewarmed;
        let mut effects = self.cancel_gpu_release();
        effects.push(hover_trace("prewarm", "arm", "reveal"));
        if released_warm {
            // A released warm shell has no surface. Create it at the expanded canvas during
            // the hover delay so the grow's first frame does not also have to reconfigure a
            // surface at the warm size.
            let (width, height) = NotchDimensions::overlay_canvas_size();
            effects.push(PlatformCommand::ResizeOverlay { width, height });
        }
        effects.push(PlatformCommand::PrewarmOverlay);
        effects
    }

    /// Parks a prewarmed-but-never-shown surface after the pointer leaves or a wake is cancelled.
    fn park_prewarmed_surface(&mut self) -> Effects<PlatformCommand> {
        if !matches!(self.surface_state, SurfaceState::Prewarmed) {
            return Effects::none();
        }
        self.surface_state = SurfaceState::Released;
        Effects::one(PlatformCommand::ReleaseGpuSurface)
    }

    fn arm_hover_enter(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.arm(
            TimerKind::HoverEnter,
            self.now.saturating_add(self.config.hover_delay),
        );
        Effects::none()
    }

    fn arm_deep_dormant(&mut self) -> Effects<PlatformCommand> {
        let effects = self.arm_gpu_release();
        self.deadlines.arm(
            TimerKind::DeepDormant,
            self.now.saturating_add(self.config.deep_dormant_timeout),
        );
        effects
    }

    /// Arms the short idle release that drops the Rune device while keeping the warm phase
    /// and its caches. Re-arming replaces the stale deadline in the single shared slot.
    fn arm_gpu_release(&mut self) -> Effects<PlatformCommand> {
        let effects = self.cancel_gpu_release();
        // A DeepDormant quiet window that ends at or before the short release would park the
        // same surface anyway; scheduling both would only leave a redundant wake behind.
        if matches!(self.surface_state, SurfaceState::Released)
            || self.config.deep_dormant_timeout <= GPU_RELEASE_DELAY
        {
            return effects;
        }
        self.deadlines.arm(
            TimerKind::GpuRelease,
            self.now.saturating_add(GPU_RELEASE_DELAY),
        );
        effects
    }

    fn cancel_all_timers(&mut self) -> Effects<PlatformCommand> {
        let mut effects = self.cancel_hover_enter();
        effects.extend(self.cancel_synthetic_hover());
        effects.extend(self.cancel_hover_leave());
        effects.extend(self.cancel_deep_dormant());
        effects.extend(self.cancel_gpu_release());
        effects.extend(self.cancel_preview());
        effects
    }

    fn cancel_preview(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::PreviewToggle);
        Effects::none()
    }

    fn cancel_hover_enter(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::HoverEnter);
        Effects::none()
    }

    fn arm_synthetic_hover(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.arm(
            TimerKind::SyntheticHoverEnter,
            self.now.saturating_add(SYNTHETIC_HOVER_DEBOUNCE),
        );
        Effects::none()
    }

    fn cancel_synthetic_hover(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::SyntheticHoverEnter);
        Effects::none()
    }

    fn cancel_hover_leave(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::HoverLeave);
        Effects::none()
    }

    fn cancel_deep_dormant(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::DeepDormant);
        Effects::none()
    }

    fn cancel_gpu_release(&mut self) -> Effects<PlatformCommand> {
        self.deadlines.cancel(TimerKind::GpuRelease);
        Effects::none()
    }
}

/// Deep coordinator pairing [`NotchMachine`] with any [`PlatformBridge`] adapter.
///
/// The session carries the virtual/host time passed to the machine's `step` and
/// `poll_deadlines` seams so callers that do not inject time themselves still advance one
/// coherent clock.
pub struct NotchSession<P: PlatformBridge> {
    machine: NotchMachine,
    platform: P,
    now: CoreTime,
}

impl<P: PlatformBridge> NotchSession<P> {
    /// Captures the initial display snapshot from `platform` and enters Tier 0 Dormant.
    pub fn start(config: NotchConfig, platform: P) -> Self {
        let initial_displays = platform.displays();
        let now = CoreTime::ZERO;
        let mut session = Self {
            machine: NotchMachine::new(config),
            platform,
            now,
        };
        session.dispatch(PlatformEvent::DisplaysChanged(initial_displays));
        let startup = session.machine.start_dormant(now);
        for cmd in startup {
            session.platform.execute(cmd);
        }
        session
    }

    /// Initializes the notch session with a full persisted [`AppConfig`], syncs initial
    /// platform preferences alongside the display snapshot, and enters Tier 0 Dormant.
    pub fn start_with_config(config: AppConfig, platform: P) -> Self {
        let initial_displays = platform.displays();
        let exclude = config.exclude_from_capture;
        let show_tray = config.show_menu_bar_icon;
        let universal_media_remote = config.universal_media_remote;
        let now = CoreTime::ZERO;
        let mut session = Self {
            machine: NotchMachine::from_app_config(config, NotchGeometry::fallback()),
            platform,
            now,
        };
        session
            .platform
            .execute(PlatformCommand::SetExcludeFromCapture { excluded: exclude });
        session
            .platform
            .execute(PlatformCommand::SetMenuBarIconVisible { visible: show_tray });
        if universal_media_remote {
            session
                .platform
                .execute(PlatformCommand::SetUniversalMediaRemote { enabled: true });
        }
        session.dispatch(PlatformEvent::DisplaysChanged(initial_displays));
        let startup = session.machine.start_dormant(now);
        for cmd in startup {
            session.platform.execute(cmd);
        }
        session
    }

    pub fn dispatch(&mut self, event: PlatformEvent) {
        let effects = self.machine.step(event, self.now);
        for cmd in effects {
            self.platform.execute(cmd);
        }
    }

    /// Steps `event` at an explicit injected instant and updates the session clock.
    pub fn dispatch_at(&mut self, event: PlatformEvent, now: CoreTime) {
        self.now = now;
        self.dispatch(event);
    }

    /// Moves the session clock to `now` and polls every due deadline.
    pub fn poll_deadlines(&mut self, now: CoreTime) {
        self.now = now;
        let effects = self.machine.poll_deadlines(now);
        for cmd in effects {
            self.platform.execute(cmd);
        }
    }

    /// Advances the session clock by `by` and polls every due deadline.
    pub fn advance(&mut self, by: Duration) {
        let now = self.now.saturating_add(by);
        self.poll_deadlines(now);
    }

    /// Advances the session clock to `now` (or the current clock if `now` is earlier) and
    /// polls every due deadline.
    pub fn advance_to(&mut self, now: CoreTime) {
        let now = now.max(self.now);
        self.poll_deadlines(now);
    }

    /// Advances to the earliest pending deadline and polls it; returns `false` when idle.
    pub fn fire_next_deadline(&mut self) -> bool {
        let Some(due) = self.machine.next_deadline() else {
            return false;
        };
        self.poll_deadlines(due);
        true
    }

    /// Advances to the pending deadline of `kind` and polls it; returns `false` if unarmed.
    pub fn fire_deadline(&mut self, kind: TimerKind) -> bool {
        let Some(due) = self.machine.deadline(kind) else {
            return false;
        };
        self.poll_deadlines(due);
        true
    }

    /// Current session clock.
    pub const fn now(&self) -> CoreTime {
        self.now
    }

    /// The earliest armed machine deadline, if any.
    pub fn next_deadline(&self) -> Option<CoreTime> {
        self.machine.next_deadline()
    }

    /// The armed deadline instant for `kind`, if any.
    pub const fn deadline(&self, kind: TimerKind) -> Option<CoreTime> {
        self.machine.deadline(kind)
    }

    /// Remaining time from the session clock to `kind`'s deadline, if armed.
    pub fn deadline_delay(&self, kind: TimerKind) -> Option<Duration> {
        self.machine
            .deadline(kind)
            .and_then(|due| due.checked_sub(self.now.as_duration()))
            .map(CoreTime::as_duration)
    }

    pub fn resync(&mut self, reason: ResyncReason) {
        let effects = self.machine.resync(reason, self.now);
        for cmd in effects {
            self.platform.execute(cmd);
        }
    }

    pub fn update_config(&mut self, config: NotchConfig) {
        let effects = self.machine.update_config(config, self.now);
        for cmd in effects {
            self.platform.execute(cmd);
        }
    }

    pub fn machine(&self) -> &NotchMachine {
        &self.machine
    }

    pub fn machine_mut(&mut self) -> &mut NotchMachine {
        &mut self.machine
    }

    pub fn platform(&self) -> &P {
        &self.platform
    }

    pub fn platform_mut(&mut self) -> &mut P {
        &mut self.platform
    }
}
