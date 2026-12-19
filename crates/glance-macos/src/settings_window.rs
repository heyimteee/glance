//! Native AppKit Settings window for Glance.
//!
//! The window is created lazily on the main thread, rendered through AppKit/WindowServer (no
//! Metal device and no Rune view), and torn down on close so every view, observer and timer is
//! released. [`glance_core::settings::SettingsSession`] remains the only state/action bridge.

// REG-072, REG-076: see docs/regressions.md
pub mod ca_trace;
pub mod gate;
mod geometry;
#[cfg(feature = "harness")]
pub mod harness;
mod pages;
mod telemetry;
mod theme;
mod views;

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSBox, NSColor, NSControl,
    NSControlTextEditingDelegate, NSEvent, NSEventModifierFlags, NSEventType, NSImageView,
    NSLayoutConstraintOrientation, NSLayoutYAxisAnchor, NSMenu, NSRunningApplication, NSScreen,
    NSScrollView, NSTableView, NSTableViewDataSource, NSTableViewDelegate,
    NSTableViewSelectionHighlightStyle, NSTableViewStyle, NSTextField,
    NSUserInterfaceItemIdentification, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWorkspace,
};
use objc2_foundation::{
    NSIndexSet, NSNotification, NSNotificationCenter, NSRunLoop, NSRunLoopCommonModes, NSString,
    NSTimer, NSURL,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use glance_core::calendar::CalendarAuthStatus;
use glance_core::config::AppConfig;
use glance_core::diag::{self, Level};
use glance_core::display::DisplayGeometry;
use glance_core::machine::{NotchPhase, SurfaceState};
use glance_core::media_adapter::MediaHelperInfo;
use glance_core::platform::SettingsTab;
use glance_core::settings::{
    APP_VERSION_LABEL, HOVER_DELAY_MS_MAX, HOVER_DELAY_MS_MIN, HOVER_DELAY_STEP_MS,
    SettingsActionSink, SettingsKeyPhase, SettingsKeyTrigger, SettingsLightSampler,
    SettingsOpenMode, SettingsSession, SettingsTelemetrySampler, TelemetryPlan, display_selection,
    memory_presentation, motion_presentation, preview_progress, settings_may_take_keys,
    tab_from_index, tab_index,
};
use glance_core::settings_page_build::{PageBuild, PageBuildPhase, PageBuildTurn};
use glance_core::settings_registry::{self, SettingId, SettingValue};
use glance_core::telemetry::phase_label;

use crate::focus;
use crate::scheduler::{self, ScheduleKey, ScheduleScope};
use theme::RgbColor;

const KEY_TELEMETRY: ScheduleKey = ScheduleKey::new("settings.telemetry");
const KEY_PREVIEW_FINISHED: ScheduleKey = ScheduleKey::new("settings.preview_finished");
const KEY_PREVIEW_REKEY: ScheduleKey = ScheduleKey::new("settings.preview_rekey");
const KEY_MEMORY_REFRESH: ScheduleKey = ScheduleKey::new("settings.memory_refresh");
const KEY_GEOMETRY_RESIZE: ScheduleKey = ScheduleKey::new("settings.geometry_resize");
const KEY_SCROLL_EDGE: ScheduleKey = ScheduleKey::new("settings.scroll_edge");
const KEY_ADVANCE_BUILD: ScheduleKey = ScheduleKey::new("settings.advance_build");
const KEY_PAGE_BUILD_TURN: ScheduleKey = ScheduleKey::new("settings.page_build_turn");
const KEY_PREBUILD_NEXT_PANE: ScheduleKey = ScheduleKey::new("settings.prebuild_next_pane");
const KEY_MAKE_KEY_DEFERRED: ScheduleKey = ScheduleKey::new("settings.make_key_deferred");
const KEY_ACTIVATE_AFTER_MENU: ScheduleKey = ScheduleKey::new("settings.activate_after_menu");
const KEY_ACTIVATE_RETRY: ScheduleKey = ScheduleKey::new("settings.activate_retry");
const KEY_QA_MENU_CAPTURE: ScheduleKey = ScheduleKey::new("settings.qa_menu_capture");
const KEY_OPEN_CONFIGURE: ScheduleKey = ScheduleKey::new("settings.open_configure");
const KEY_REOPEN: ScheduleKey = ScheduleKey::new("settings.reopen");
const KEY_PREWARM: ScheduleKey = ScheduleKey::new("settings.prewarm");

const SIDEBAR_WIDTH: f64 = 222.0;
const WINDOW_MIN_W: f64 = 720.0;
const WINDOW_MIN_H: f64 = 500.0;
/// The designed content height. The General page's document is ~559 pt at the default width
/// (audit 01 §9 Q1), and the pane clip is 56 pt shorter than the content view, so 620 is the
/// smallest round height that shows every General row without scrolling. The minimum stays 500:
/// a user may still shrink the window and scroll.
const WINDOW_DEFAULT_H: f64 = 620.0;
const WINDOW_MAX: f64 = 2000.0;

/// Sentinel for "no settled current footprint" in [`StatusInner::displayed_bits`].
const DISPLAYED_MEASURING: u64 = u64::MAX;

/// Cross-thread readable status for the release gate and the host slot.
#[derive(Clone)]
pub struct SettingsWindowStatus {
    inner: Arc<StatusInner>,
}

struct StatusInner {
    open: AtomicBool,
    ready: AtomicBool,
    visible: AtomicBool,
    pending_timer: AtomicBool,
    pending_open: AtomicBool,
    displayed_bits: AtomicU64,
    window_number: AtomicI64,
}

impl Default for SettingsWindowStatus {
    fn default() -> Self {
        Self {
            inner: Arc::new(StatusInner {
                open: AtomicBool::new(false),
                ready: AtomicBool::new(false),
                visible: AtomicBool::new(false),
                pending_timer: AtomicBool::new(false),
                pending_open: AtomicBool::new(false),
                displayed_bits: AtomicU64::new(DISPLAYED_MEASURING),
                window_number: AtomicI64::new(0),
            }),
        }
    }
}

impl SettingsWindowStatus {
    pub fn is_open(&self) -> bool {
        self.inner.open.load(Ordering::Relaxed)
    }

    pub fn is_ready(&self) -> bool {
        self.inner.ready.load(Ordering::Relaxed)
    }

    pub fn is_visible(&self) -> bool {
        self.inner.visible.load(Ordering::Relaxed)
    }

    /// A window has been requested and is being built on the next run-loop turn.
    pub fn is_pending(&self) -> bool {
        self.inner.pending_open.load(Ordering::Relaxed)
    }

    fn set_pending_open(&self, pending: bool) {
        self.inner.pending_open.store(pending, Ordering::Relaxed);
    }

    pub fn has_pending_timer(&self) -> bool {
        self.inner.pending_timer.load(Ordering::Relaxed)
    }

    pub fn displayed_mb(&self) -> Option<f64> {
        let bits = self.inner.displayed_bits.load(Ordering::Relaxed);
        (bits != DISPLAYED_MEASURING).then(|| f64::from_bits(bits))
    }

    pub fn window_number(&self) -> Option<u32> {
        u32::try_from(self.inner.window_number.load(Ordering::Relaxed))
            .ok()
            .filter(|number| *number != 0)
    }

    fn set_open(&self, open: bool) {
        self.inner.open.store(open, Ordering::Relaxed);
    }

    fn set_ready(&self, ready: bool) {
        self.inner.ready.store(ready, Ordering::Relaxed);
    }

    fn set_visible(&self, visible: bool) {
        self.inner.visible.store(visible, Ordering::Relaxed);
    }

    fn set_pending(&self, pending: bool) {
        self.inner.pending_timer.store(pending, Ordering::Relaxed);
    }

    fn set_displayed(&self, mb: Option<f64>) {
        let bits = mb.map_or(DISPLAYED_MEASURING, f64::to_bits);
        self.inner.displayed_bits.store(bits, Ordering::Relaxed);
    }

    fn set_window_number(&self, number: Option<i64>) {
        self.inner
            .window_number
            .store(number.unwrap_or(0), Ordering::Relaxed);
    }
}

/// Live state pushed into an already-open window (no hooks, no resample).
pub struct SettingsSync {
    pub config: AppConfig,
    pub displays: Vec<DisplayGeometry>,
    pub calendar_auth: CalendarAuthStatus,
    pub phase: NotchPhase,
    pub media_helper: MediaHelperInfo,
}

/// Everything the native window needs from the running app for one open.
pub struct SettingsRequest {
    pub config: AppConfig,
    pub displays: Vec<DisplayGeometry>,
    pub calendar_auth: CalendarAuthStatus,
    pub phase: NotchPhase,
    pub media_helper: MediaHelperInfo,
    pub tab: SettingsTab,
    pub action_sink: SettingsActionSink,
    pub telemetry_sampler: SettingsTelemetrySampler,
    pub light_sampler: glance_core::settings::SettingsLightSampler,
    pub on_close: Arc<dyn Fn() + Send + Sync>,
    /// Reports whether the Settings window currently holds key/frontmost status. The machine
    /// suspends hover only while Settings is frontmost-modal; switching to another app re-arms
    /// it even though the window stays open.
    pub on_focus_change: Arc<dyn Fn(bool) + Send + Sync>,
    /// Re-reads Calendar authorization. Called on open, when the window becomes key, and when
    /// the Media & Calendar pane appears.
    pub on_recheck_calendar: Arc<dyn Fn() + Send + Sync>,
}

thread_local! {
    static WINDOW: RefCell<Option<OpenWindow>> = const { RefCell::new(None) };
    static CURRENT_CONTROLLER: RefCell<Option<Retained<SettingsWindowController>>> = const { RefCell::new(None) };
    static LAST_POSITION: RefCell<Option<(f64, f64)>> = const { RefCell::new(None) };
    /// Measurement-only pre-created empty NSPanel (`GLANCE_SETTINGS_SHELL=launch|hover`).
    static PREBUILT_SHELL: RefCell<Option<Retained<views::SettingsWindow>>> = const { RefCell::new(None) };
}

/// Process-wide harness placement switch: all harness threads share it, not a thread-local.
static BOTTOM_LEFT: AtomicBool = AtomicBool::new(false);

/// QA-only: place a visible-tier harness Settings window at the screen's bottom-left corner.
/// This is never enabled by product code; approved visible-tier tests and soak harnesses call it
/// explicitly. The hidden Settings matrix calls it with `false`: the virtual session keeps its
/// window below the wallpaper, where placement cannot expose it (ADR 0005/0010).
pub fn qa_set_bottom_left(enabled: bool) {
    BOTTOM_LEFT.store(enabled, Ordering::Relaxed);
}

/// True when a test/gate/soak/live harness is driving this process.
///
/// Visible harness paths use the bottom-left corner for a predictable position; that is a
/// placement convention, not a hiding mechanism. The hidden tier relies on the virtual session's
/// below-wallpaper window level instead. Product runs match neither the switch nor the env names.
fn harness_bottom_left() -> bool {
    BOTTOM_LEFT.load(Ordering::Relaxed)
        || real_input()
        || std::env::var_os("GLANCE_BACKGROUND").is_some()
        || std::env::var_os("GLANCE_LIVE_E2E").is_some()
        || std::env::var_os("GLANCE_SETTINGS_QA_DIR").is_some()
        || std::env::var_os("GLANCE_RELEASE_GATE").is_some()
        || std::env::var_os("GLANCE_GATE_MODE").is_some()
}

/// Places `window` at the bottom-left of its screen's visible frame, respecting Dock and menu bar
/// insets. Returns false when no screen is available.
fn place_bottom_left(window: &NSWindow) -> bool {
    let Some(screen) = window
        .screen()
        .or_else(|| MainThreadMarker::new().and_then(NSScreen::mainScreen))
    else {
        return false;
    };
    let visible = screen.visibleFrame();
    window.setFrameOrigin(NSPoint::new(visible.origin.x, visible.origin.y));
    true
}

/// True only when a QA harness launched this process. Product launches must ignore every
/// placement/capture hook even if one of their environment variables leaks in.
pub fn qa_harness_enabled() -> bool {
    std::env::args().any(|argument| argument.starts_with("--glance-harness="))
        || std::env::var_os("GLANCE_SETTINGS_QA_DIR").is_some()
}

/// The frame origin Settings uses when it opens. Computed once, before the window is ordered
/// front: no `center()`, no autosave, no post-show `setFrame`.
fn initial_settings_origin(mtm: MainThreadMarker, size: NSSize) -> NSPoint {
    // Harness-only placement: dynamic away-tier free-region selection. Never used by product.
    if qa_harness_enabled()
        && let Ok(value) = std::env::var("GLANCE_SETTINGS_ORIGIN")
    {
        let parts: Vec<f64> = value
            .split(',')
            .filter_map(|part| part.trim().parse().ok())
            .collect();
        if parts.len() == 2 {
            return NSPoint::new(parts[0], parts[1]);
        }
    }
    let remembered = LAST_POSITION.with(|position| *position.borrow());
    let screens = NSScreen::screens(mtm);
    let mut chosen = NSScreen::mainScreen(mtm);
    for screen in screens.iter() {
        // The notched built-in display reports a top safe-area inset; prefer it.
        if screen.safeAreaInsets().top > 0.0 {
            chosen = Some(screen);
            break;
        }
    }
    let Some(screen) = chosen else {
        return NSPoint::new(0.0, 0.0);
    };
    let visible = screen.visibleFrame();
    if let Some((x, y)) = remembered {
        let fits = x >= visible.origin.x
            && y >= visible.origin.y
            && x + size.width <= visible.origin.x + visible.size.width
            && y + size.height <= visible.origin.y + visible.size.height;
        if fits {
            return NSPoint::new(x, y);
        }
    }
    NSPoint::new(
        visible.origin.x + (visible.size.width - size.width) / 2.0,
        visible.origin.y + (visible.size.height - size.height) / 2.0,
    )
}

/// Unix ms when the deferred build actually starts (gate evidence).
pub static SETTINGS_WORK_MS: AtomicU64 = AtomicU64::new(0);

/// Count of panes built by the post-show prebuild (gate evidence).
pub static PANE_PREBUILDS: AtomicU64 = AtomicU64::new(0);

/// How a user-initiated Settings open takes focus. Selected by experiment; see docs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationMode {
    Immediate,
    AfterMenu,
    NonactivatingPanel,
}

static ACTIVATION_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_activation_mode(mode: ActivationMode) {
    let value = match mode {
        ActivationMode::Immediate => 0,
        ActivationMode::AfterMenu => 1,
        ActivationMode::NonactivatingPanel => 2,
    };
    ACTIVATION_MODE.store(value, Ordering::Relaxed);
}

/// Float only while the panel is key. A non-key open is a normal-level window ordered front; it
/// must not keep floating over the app the user returns to.
fn apply_panel_level(window: &NSWindow, key: bool) {
    if let Some(shadow_level) = crate::shadow_host::active_shadow_level() {
        crate::shadow_host::configure_shadow_window(window, shadow_level);
        return;
    }
    if activation_mode() != ActivationMode::NonactivatingPanel {
        return;
    }
    gate::trace_mark("pl_enter");
    let above_discord = std::env::var_os("GLANCE_SETTINGS_ABOVE_DISCORD").is_some();
    let level = match glance_core::settings::settings_panel_level(key, above_discord) {
        glance_core::settings::SettingsPanelLevel::Normal => objc2_app_kit::NSNormalWindowLevel,
        glance_core::settings::SettingsPanelLevel::Floating => objc2_app_kit::NSFloatingWindowLevel,
        // Harness calibration: keep the test window above a full-screen user call window even
        // while it is not key. The WS owner is still re-verified before every real event.
        glance_core::settings::SettingsPanelLevel::FloatingAbove => {
            objc2_app_kit::NSFloatingWindowLevel + 1
        }
    };
    gate::trace_mark("pl_set_begin");
    if !glance_core::settings::settings_level_change_needed(window.level(), level) {
        // The panel is already at the level this state asks for. `setLevel:` is a real
        // WindowServer call even for the same value; make the redundant one a no-op (#155).
        gate::trace_mark("pl_same");
        gate::trace_mark("pl_set_end");
        gate::trace_mark("pl_exit");
        return;
    }
    window.setLevel(level);
    gate::trace_mark("pl_set_end");
    diag::event(Level::Debug, "settings.level")
        .field("level", level)
        .emit();
    gate::trace_mark("pl_exit");
}

fn activation_mode() -> ActivationMode {
    // B (titled non-activating panel) is the adopted design. A and Immediate are debug-only until
    // the manual real-click check is recorded.
    if let Ok(value) = std::env::var("GLANCE_SETTINGS_ACTIVATION_DEBUG") {
        return match value.as_str() {
            "after-menu" => ActivationMode::AfterMenu,
            "immediate" => ActivationMode::Immediate,
            _ => ActivationMode::NonactivatingPanel,
        };
    }
    ActivationMode::NonactivatingPanel
}

/// The focus mode of one open, from the public `focused` flag `open_or_focus` receives.
fn open_mode_from_focused(focused: bool) -> SettingsOpenMode {
    SettingsOpenMode::from_background(!focused)
}

/// Whether Glance is the active app right now: the input to [`settings_may_take_keys`].
fn app_is_active() -> bool {
    MainThreadMarker::new().is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive())
}

/// Real-input gate mode: write target rects and content hashes to the session log.
static REAL_INPUT: AtomicBool = AtomicBool::new(false);

pub fn set_real_input(enabled: bool) {
    REAL_INPUT.store(enabled, Ordering::Relaxed);
}

fn real_input() -> bool {
    REAL_INPUT.load(Ordering::Relaxed)
}

/// Fingerprint of the visible Settings state (config + active tab), for before/after comparisons.
pub fn qa_state_fingerprint() -> u64 {
    let text = WINDOW.with(|slot| {
        let Ok(slot) = slot.try_borrow() else {
            return String::new();
        };
        let Some(open) = slot.as_ref() else {
            return String::new();
        };
        let session = open.controller.ivars().session.borrow();
        format!(
            "{:?}|{:?}",
            session.model().config(),
            session.model().active_tab()
        )
    });
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

static WINDOW_ID: AtomicU64 = AtomicU64::new(0);
static CONTAINED_PANICS: AtomicU64 = AtomicU64::new(0);

/// Records one panic contained at an AppKit callback boundary, for the interaction harness.
pub fn note_contained_panic() {
    CONTAINED_PANICS.fetch_add(1, Ordering::Relaxed);
}

pub fn qa_contained_panic_count() -> u64 {
    CONTAINED_PANICS.load(Ordering::Relaxed)
}

struct OpenWindow {
    id: u64,
    controller: Retained<SettingsWindowController>,
    status: SettingsWindowStatus,
}

type CloseHandler = Arc<dyn Fn() + Send + Sync>;

struct Ui {
    window: Retained<views::SettingsWindow>,
    table: Retained<NSTableView>,
    bar_separator: Retained<views::Panel>,
    sidebar_phase: Retained<views::ThemedLabel>,
    sidebar_phase_dot: Retained<NSBox>,
    detail: Retained<views::Panel>,
    /// The active page's scroll view. Its frame is derived from the pane rect on attach and
    /// after every resize; it is never copied from another view. `None` until a page is
    /// attached.
    page_scroll: Option<Retained<NSScrollView>>,
    pages: [Option<Retained<NSView>>; 3],
    scrolls: [Option<Retained<NSScrollView>>; 3],
    pane: usize,
    general: Option<pages::GeneralPane>,
    media: Option<pages::MediaPane>,
    memory: Option<pages::MemoryPane>,
    focus_chains: [Vec<Retained<NSView>>; 3],
}

/// One post-show page build in flight. The core [`PageBuild`] owns the pane, generation and
/// phase; this value owns the AppKit views until the build commits them into [`Ui`].
struct PageBuildJob {
    build: PageBuild,
    work: Option<PageWork>,
    /// The Memory page's layout is split once: turn 0 installs the scroll, turn 1 lays it out.
    /// The core phase stays `Layout`; this is the one permitted split of that phase.
    layout_step: u8,
}

/// One phase run either completed the phase or completed only its first split step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhaseOutcome {
    Done,
    More,
}

/// The AppKit side of one page build: the built view, its scroll shell and the pane handles.
struct PageWork {
    index: usize,
    view: Retained<NSView>,
    scroll: Retained<NSScrollView>,
    general: Option<pages::GeneralPane>,
    media: Option<pages::MediaPane>,
    memory: Option<pages::MemoryPane>,
    /// Installed below the active page, so a layout/raster pass can be visible and bounded by
    /// the pane's visible rect. The initial pre-show page is built with `visible = false`.
    visible: bool,
    /// Clip width at the end of the layout pass. The raster turn re-lays out only when a
    /// resize changed it; an unconditional pass added ~1 ms to every raster.
    laid_out_width: Cell<f64>,
}

/// Result of one timer-driven real-window stress segment, readable from the soak thread.
#[allow(dead_code)]
pub struct QaStressReport {
    actions: AtomicU64,
    panes: AtomicU64,
    panics: AtomicU64,
    peak_bits: AtomicU64,
    final_bits: AtomicU64,
    done: AtomicBool,
}

#[allow(dead_code)]
impl QaStressReport {
    fn new() -> Self {
        Self {
            actions: AtomicU64::new(0),
            panes: AtomicU64::new(0),
            panics: AtomicU64::new(0),
            peak_bits: AtomicU64::new(0.0f64.to_bits()),
            final_bits: AtomicU64::new(0.0f64.to_bits()),
            done: AtomicBool::new(false),
        }
    }

    fn note_memory(&self, mb: f64) {
        let bits = mb.to_bits();
        let mut peak = self.peak_bits.load(Ordering::Relaxed);
        while mb > f64::from_bits(peak)
            && self
                .peak_bits
                .compare_exchange(peak, bits, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            peak = self.peak_bits.load(Ordering::Relaxed);
        }
        self.final_bits.store(bits, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> (u64, u64, u64, f64, f64) {
        (
            self.actions.load(Ordering::Relaxed),
            self.panes.load(Ordering::Relaxed),
            self.panics.load(Ordering::Relaxed),
            f64::from_bits(self.peak_bits.load(Ordering::Relaxed)),
            f64::from_bits(self.final_bits.load(Ordering::Relaxed)),
        )
    }
}

static QA_STRESS_REPORT: std::sync::Mutex<Option<Arc<QaStressReport>>> =
    std::sync::Mutex::new(None);

#[allow(dead_code)]
struct QaStressState {
    deadline: Instant,
    seed: u64,
    last_sample: Instant,
    report: Arc<QaStressReport>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuildStage {
    Window,
    Content,
    SidebarHeader,
    SidebarHeaderLayout,
    SidebarTable,
    TableRows,
    TableLayout,
    SidebarFooter,
    SidebarLayout,
    SidebarLayoutTail,
    Detail,
    Ui,
    InitialPaneStart,
    InitialPaneFinish,
    InitialPaneInstall,
    InitialPaneLayout,
    OrderFront,
    Present,
    Done,
}

impl BuildStage {
    const fn name(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Content => "content",
            Self::SidebarHeader => "sidebar_header",
            Self::SidebarHeaderLayout => "sidebar_header_layout",
            Self::SidebarTable => "sidebar_table",
            Self::TableRows => "table_rows",
            Self::TableLayout => "table_layout",
            Self::SidebarFooter => "sidebar_footer",
            Self::SidebarLayout => "sidebar_layout",
            Self::SidebarLayoutTail => "sidebar_layout_tail",
            Self::Detail => "detail",
            Self::Ui => "ui",
            Self::InitialPaneStart | Self::InitialPaneFinish => "pane_build",
            Self::InitialPaneInstall => "pane_layout",
            Self::InitialPaneLayout => "initial_pane",
            Self::OrderFront => "order_front",
            Self::Present => "present",
            Self::Done => "done",
        }
    }
}

/// Partial chrome while the staged build runs. Every view is retained; dropping this state
/// (close or cancellation) releases a half-built window without touching a torn-down one.
struct BuildState {
    stage: BuildStage,
    focused: bool,
    initial_index: usize,
    window: Option<Retained<views::SettingsWindow>>,
    content: Option<Retained<views::Panel>>,
    sidebar: Option<Retained<views::Panel>>,
    detail: Option<Retained<views::Panel>>,
    sidebar_stack: Option<Retained<objc2_app_kit::NSStackView>>,
    table: Option<Retained<NSTableView>>,
    table_scroll: Option<Retained<NSScrollView>>,
    table_row: usize,
    bar_separator: Option<Retained<views::Panel>>,
    footer_phase: Option<Retained<views::ThemedLabel>>,
    footer_dot: Option<Retained<NSBox>>,
    initial_general_draft: Option<pages::GeneralDraft>,
    initial_work: Option<PageWork>,
}

/// Live native Settings controllers. The gate asserts this returns to zero after a close.
static LIVE_CONTROLLERS: AtomicU64 = AtomicU64::new(0);

/// Number of native Settings controllers currently allocated.
pub fn live_controllers() -> u64 {
    LIVE_CONTROLLERS.load(Ordering::Relaxed)
}

struct ControllerIvars {
    id: u64,
    schedule_scope: ScheduleScope,
    qa_force_active: Cell<bool>,
    /// Focus policy of the current open: a user open may key the panel, a background/gate
    /// open is show-only. Click handling asks [`settings_may_take_keys`] with this mode.
    open_mode: Cell<SettingsOpenMode>,
    qa_menu: RefCell<Option<Retained<NSMenu>>>,
    qa_menu_path: RefCell<Option<String>>,
    status: SettingsWindowStatus,
    session: RefCell<SettingsSession>,
    ui: RefCell<Option<Ui>>,
    on_close: RefCell<Option<CloseHandler>>,
    on_focus_change: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    on_recheck_calendar: RefCell<Option<Arc<dyn Fn() + Send + Sync>>>,
    clock: Instant,
    reduced_motion: Cell<bool>,
    suppress_selection: Cell<bool>,
    initial_pane: Cell<usize>,
    activation_done: Cell<bool>,
    last_memory_presentation: RefCell<Option<glance_core::settings::MemoryPresentation>>,
    build: RefCell<Option<BuildState>>,
    /// The one post-show page build in flight, and the generation that owns it.
    page_build: RefCell<Option<PageBuildJob>>,
    build_generation: Cell<u64>,
    /// Which open/reopen the Settings click-to-key gate belongs to (#155). A frame callback
    /// from an older open is ignored.
    key_generation: Cell<u64>,
    telemetry_queue: RefCell<Option<telemetry::TelemetryQueue>>,
    telemetry_samplers: RefCell<Option<(SettingsTelemetrySampler, SettingsLightSampler)>>,
    telemetry_in_flight: Cell<bool>,
    telemetry_seq: Cell<u64>,
    park_before: Cell<Option<u64>>,
    park_feedback_until: Cell<Option<f64>>,
    scroll_edge_pending: Cell<bool>,
    preview_runs: Cell<u64>,
    last_memory_prewarm: Cell<Option<Instant>>,
    preview_started: Cell<Option<Instant>>,
    preview_duration: Cell<f64>,
    preview_restore_key: Cell<bool>,
    skip_memory_update_once: Cell<bool>,
    last_geometry: RefCell<Option<String>>,
    observer_count: Cell<usize>,
    stress: RefCell<Option<QaStressState>>,
    stress_timer: RefCell<Option<Retained<NSTimer>>>,
}

impl Drop for ControllerIvars {
    fn drop(&mut self) {
        LIVE_CONTROLLERS.fetch_sub(1, Ordering::Relaxed);
    }
}

define_class!(
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsController"]
    #[ivars = ControllerIvars]
    struct SettingsWindowController;

    unsafe impl NSObjectProtocol for SettingsWindowController {}

    unsafe impl NSControlTextEditingDelegate for SettingsWindowController {}

    unsafe impl NSWindowDelegate for SettingsWindowController {
        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("window_did_become_key", || {
            gate::trace_mark("wk_enter");
            if let Some(window) = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone()) {
                window.note_keyed();
            }
            diag::event(Level::Info, "settings.focus")
                .field("key_window", 1)
                .emit();
            gate::trace_mark("wk_log");
            // Settings is frontmost-modal again: hover must yield behind it. The machine treats
            // this exactly like the initial open (idempotent while already suspended).
            if let Some(on_focus_change) = self.ivars().on_focus_change.as_ref() {
                gate::trace_mark("wk_notch_begin");
                on_focus_change(true);
                gate::trace_mark("wk_notch_end");
            }
            if real_input()
                && let Some(window) = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone())
                && let Some(first) = window.firstResponder()
            {
                diag::event(Level::Debug, "settings.focus")
                    .field(
                        "first",
                        objc2::runtime::AnyObject::class(&first)
                            .name()
                            .to_string_lossy(),
                    )
                    .field("real", 1)
                    .emit();
            }
            gate::trace_mark("wk_level_begin");
            if let Some(window) = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone()) {
                apply_panel_level(&window, true);
            }
            gate::trace_mark("wk_level_end");
            gate::trace_mark("wk_wbk_begin");
            self.window_became_key();
            gate::trace_mark("wk_wbk_end");
            gate::trace_mark("wk_exit");
            });
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("window_did_resign_key", || {
                gate::trace_mark("wr_enter");
                if let Some(window) = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone()) {
                    window.note_resigned();
                }
                diag::event(Level::Info, "settings.focus")
                    .field("key_window", 0)
                    .emit();
                let window = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone());
                if let Some(window) = window.as_ref() {
                    apply_panel_level(window, false);
                }
                // Another app (or a sheet inside Settings) owns the foreground now. Settings is
                // no longer frontmost-modal, so the notch hover wake comes back even though the
                // window stays open. A sheet keeps the window modal; hover stays suspended.
                let has_attached_sheet = window
                    .as_ref()
                    .is_some_and(|window| window.attachedSheet().is_some());
                if !has_attached_sheet
                    && let Some(on_focus_change) = self.ivars().on_focus_change.as_ref()
                {
                    on_focus_change(false);
                }
                self.clear_sidebar_hover();
                self.invalidate_sidebar_rows();
            });
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("window_will_close", || {
            self.teardown_and_close();
            });
        }
    }

    unsafe impl NSTableViewDataSource for SettingsWindowController {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table_view: &NSTableView) -> isize {
            crate::objc_guard::guarded("number_of_rows", 0, || 3)
        }
    }

    unsafe impl NSTableViewDelegate for SettingsWindowController {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for_row(
            &self,
            table_view: &NSTableView,
            _table_column: Option<&objc2_app_kit::NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            crate::objc_guard::guarded("view_for_row", None, || {
                let build = || -> Option<Retained<NSView>> {
                    let mtm = MainThreadMarker::new()?;
                    let items = [
                        ("General", "slider.horizontal.3"),
                        ("Media & Calendar", "music.note.list"),
                        ("Memory & Performance", "memorychip"),
                    ];
                    let (title, symbol) = *items.get(row as usize)?;
                    let selected = table_view.selectedRow() == row;
                    let cell = views::NavCell::new(mtm, title, symbol, selected);
                    Some(Retained::into_super(cell))
                };
                build()
            })
        }

        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view_for_row(
            &self,
            _table_view: &NSTableView,
            _row: isize,
        ) -> Option<Retained<objc2_app_kit::NSTableRowView>> {
            crate::objc_guard::guarded("row_view_for_row", None, || {
                let build = || -> Option<Retained<objc2_app_kit::NSTableRowView>> {
                    let mtm = MainThreadMarker::new()?;
                    Some(Retained::into_super(views::SidebarRow::new(mtm)))
                };
                build()
            })
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_did_change(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("selection_did_change", || {
            gate::note_select();
            gate::trace_mark("selection");
            let row = self.ivars().ui.borrow().as_ref().map_or(-1, |ui| ui.table.selectedRow());
            let key = self.ivars().ui.borrow().as_ref().is_some_and(|ui| ui.window.isKeyWindow());
            diag::event(Level::Debug, "settings.sidebar_select")
                .field("row", row)
                .field("suppress", self.ivars().suppress_selection.get())
                .field("key", key)
                .emit();
            if self.ivars().suppress_selection.get() {
                return;
            }
            let row = self
                .ivars()
                .ui
                .borrow()
                .as_ref()
                .map(|ui| ui.table.selectedRow())
                .unwrap_or(-1);
            if row >= 0 {
                self.show_pane(row as usize);
            }
            });
        }
    }

    impl SettingsWindowController {
        #[unsafe(method(displayChanged:))]
        fn display_changed(&self, sender: &objc2_app_kit::NSPopUpButton) {
            crate::objc_guard::guarded_void("display_changed", || {
            let index = sender.indexOfSelectedItem();
            let selection = {
                let session = self.ivars().session.borrow();
                display_selection(session.model())
            };
            let uuid = usize::try_from(index)
                .ok()
                .and_then(|index| selection.options.get(index))
                .and_then(|option| option.uuid.clone());
            self.ivars().session.borrow_mut().select_display(uuid);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(autoSwitchChanged:))]
        fn auto_switch_changed(&self, sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("auto_switch_changed", || {
            let on = sender.state() == objc2_app_kit::NSControlStateValueOn;
            self.ivars().session.borrow_mut().set_auto_switch_display(on);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(fullscreenChanged:))]
        fn fullscreen_changed(&self, sender: &objc2_app_kit::NSSegmentedControl) {
            crate::objc_guard::guarded_void("fullscreen_changed", || {
            let descriptor = settings_registry::descriptor(SettingId::FullscreenAutoHide);
            let policy = usize::try_from(sender.selectedSegment())
                .ok()
                .and_then(|index| descriptor.variant_value(index))
                .and_then(|value| match value {
                    SettingValue::FullscreenAutoHide(policy) => Some(*policy),
                    _ => None,
                })
                .unwrap_or_else(|| AppConfig::default().fullscreen_auto_hide);
            self.ivars()
                .session
                .borrow_mut()
                .set_fullscreen_auto_hide(policy);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(hoverChanged:))]
        fn hover_changed(&self, sender: &objc2_app_kit::NSSlider) {
            crate::objc_guard::guarded_void("hover_changed", || {
            let descriptor = settings_registry::descriptor(SettingId::HoverDelayMs);
            let (min, max) = descriptor
                .unsigned_bounds()
                .unwrap_or((HOVER_DELAY_MS_MIN, HOVER_DELAY_MS_MAX));
            let min = min as f64;
            let max = max as f64;
            let step = descriptor.slider_step().unwrap_or(HOVER_DELAY_STEP_MS) as f64;
            let raw = sender.doubleValue().clamp(min, max);
            let snapped = ((raw / step).round() * step).clamp(min, max) as u64;
            sender.setDoubleValue(snapped as f64);
            self.ivars()
                .session
                .borrow_mut()
                .set_hover_delay_ms(snapped);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(hoverDec:))]
        fn hover_dec(&self, _sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("hover_dec", || {
            self.nudge_hover(-1.0);
            });
        }

        #[unsafe(method(hoverInc:))]
        fn hover_inc(&self, _sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("hover_inc", || {
            self.nudge_hover(1.0);
            });
        }

        #[unsafe(method(dormantChanged:))]
        fn dormant_changed(&self, sender: &objc2_app_kit::NSPopUpButton) {
            crate::objc_guard::guarded_void("dormant_changed", || {
            let descriptor = settings_registry::descriptor(SettingId::DeepDormantSecs);
            let secs = usize::try_from(sender.indexOfSelectedItem())
                .ok()
                .and_then(|index| descriptor.preset_value(index))
                .unwrap_or_else(|| AppConfig::default().deep_dormant_secs);
            self.ivars()
                .session
                .borrow_mut()
                .set_deep_dormant_secs(secs);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(motionChanged:))]
        fn motion_changed(&self, sender: &objc2_app_kit::NSSegmentedControl) {
            crate::objc_guard::guarded_void("motion_changed", || {
            let descriptor = settings_registry::descriptor(SettingId::MotionSpeed);
            let speed = usize::try_from(sender.selectedSegment())
                .ok()
                .and_then(|index| descriptor.variant_value(index))
                .and_then(|value| match value {
                    SettingValue::MotionSpeed(speed) => Some(*speed),
                    _ => None,
                })
                .unwrap_or_else(|| AppConfig::default().motion_speed);
            self.ivars()
                .session
                .borrow_mut()
                .set_motion_speed(speed.get());
            self.refresh_after_change();
            });
        }

        #[unsafe(method(previewChanged:))]
        fn preview_changed(&self, _sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("preview_changed", || {
            diag::event(Level::Info, "settings.preview")
                .field("action", "clicked")
                .emit();
            self.preview_motion();
            });
        }

        #[unsafe(method(captureChanged:))]
        fn capture_changed(&self, sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("capture_changed", || {
            let on = sender.state() == objc2_app_kit::NSControlStateValueOn;
            self.ivars()
                .session
                .borrow_mut()
                .set_exclude_from_capture(on);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(menubarChanged:))]
        fn menubar_changed(&self, sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("menubar_changed", || {
            let on = sender.state() == objc2_app_kit::NSControlStateValueOn;
            self.ivars()
                .session
                .borrow_mut()
                .set_show_menu_bar_icon(on);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(mediaRemoteChanged:))]
        fn media_remote_changed(&self, sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("media_remote_changed", || {
            let on = sender.state() == objc2_app_kit::NSControlStateValueOn;
            self.ivars()
                .session
                .borrow_mut()
                .set_universal_media_remote(on);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(compactPillLayoutChanged:))]
        fn compact_pill_layout_changed(&self, sender: &objc2_app_kit::NSSegmentedControl) {
            crate::objc_guard::guarded_void("compact_pill_layout_changed", || {
            let descriptor = settings_registry::descriptor(SettingId::CompactPillLayout);
            let layout = usize::try_from(sender.selectedSegment())
                .ok()
                .and_then(|index| descriptor.variant_value(index))
                .and_then(|value| match value {
                    SettingValue::CompactPillLayout(layout) => Some(*layout),
                    _ => None,
                })
                .unwrap_or_else(|| AppConfig::default().compact_pill_layout);
            self.ivars()
                .session
                .borrow_mut()
                .set_compact_pill_layout(layout);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(calendarChanged:))]
        fn calendar_changed(&self, sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("calendar_changed", || {
            let on = sender.state() == objc2_app_kit::NSControlStateValueOn;
            self.ivars()
                .session
                .borrow_mut()
                .set_calendar_enabled(on);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(calendarCta:))]
        fn calendar_cta(&self, _sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("calendar_cta", || {
            let auth = self.ivars().session.borrow().model().calendar_auth();
            match auth {
                CalendarAuthStatus::NotDetermined => {
                    self.ivars().session.borrow_mut().request_calendar_access();
                }
                CalendarAuthStatus::Authorized | CalendarAuthStatus::Denied => {
                    open_calendar_privacy_settings();
                }
                CalendarAuthStatus::Disabled => {}
            }
            self.refresh_after_change();
            });
        }

        #[unsafe(method(refreshMemory:))]
        fn refresh_memory(&self, _sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("refresh_memory", || {
            self.refresh_session();
            });
        }

        #[unsafe(method(trimAndPark:))]
        fn trim_and_park(&self, _sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("trim_and_park", || {
            let before = {
                let session = self.ivars().session.borrow();
                let footprint = session.model().telemetry().footprint_bytes;
                (footprint > 0).then_some(footprint)
            };
            self.ivars().park_before.set(before);
            self.ivars().park_feedback_until.set(None);
            let now = self.now();
            self.ivars()
                .session
                .borrow_mut()
                .trigger_force_deep_dormant_deferred(now);
            self.publish_status();
            self.apply_snapshot();
            self.schedule_timer();
            self.maybe_show_park_feedback();
            });
        }

        #[unsafe(method(pageBuildTurn:))]
        fn page_build_turn(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("page_build_turn", || {
                self.advance_page_build();
            });
        }

        #[unsafe(method(prebuildNextPane:))]
        fn prebuild_next_pane(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("prebuild_next_pane", || {
                if !self.ivars().status.is_open() {
                    return;
                }
                // A page build owns the single build slot until its commit; it schedules the
                // next prebuild itself. A second selector must never start a competing build.
                if self.ivars().page_build.borrow().is_some() {
                    return;
                }
                gate::trace_mark("prebuild_begin");
                let initial = self.ivars().initial_pane.get();
                let order = [initial, (initial + 1) % 3, (initial + 2) % 3];
                let mut index = None;
                for candidate in order {
                    let exists = self
                        .ivars()
                        .ui
                        .borrow()
                        .as_ref()
                        .is_some_and(|ui| ui.pages[candidate].is_some());
                    if !exists {
                        index = Some(candidate);
                        break;
                    }
                }
                if let Some(index) = index {
                    let build_start = gate::StageClock::start();
                    if self.start_page_build(index) {
                        let us = build_start.elapsed().as_micros() as u64;
                        gate::note_build_stage_clock("pane_build", us, &build_start);
                        diag::event(Level::Debug, "settings.build")
                            .field("stage", "pane")
                            .field("index", index)
                            .field("us", us)
                            .emit();
                    }
                } else {
                    diag::event(Level::Debug, "settings.build")
                        .field("stage", "prebuild_done")
                        .emit();
                }
                gate::trace_mark("prebuild_end");
            });
        }

        #[unsafe(method(advanceBuild:))]
        fn advance_build_timer(&self, _sender: Option<&AnyObject>) {
            // Runs from the main-thread scheduler: a panic here must never unwind across
            // the Objective-C frame. A contained panic still fails the build and tears the
            // half-built window down through the same close path as an ordinary error.
            let completed = crate::objc_guard::guarded("advance_build", false, || {
                self.advance_build();
                true
            });
            if !completed {
                // Teardown itself must not unwind across the AppKit frame either.
                crate::objc_guard::guarded_void("fail_build_after_panic", || {
                    self.fail_build("build stage panicked");
                });
            }
        }

        #[unsafe(method(makeKeyDeferred:))]
        fn make_key_deferred(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("make_key_deferred", || {
                gate::trace_mark("dk_enter");
                if crate::shadow_host::active_shadow_level().is_some() {
                    gate::trace_mark("dk_shadow_skip");
                    gate::trace_mark("dk_exit");
                    return;
                }
                if !self.ivars().status.is_open() {
                    gate::trace_mark("dk_closed");
                    return;
                }
                let mode = self.ivars().open_mode.get();
                gate::trace_mark("dk_checked");
                let active = app_is_active();
                // The one focus rule (#155): with another app active, the non-activating panel
                // must stay non-key. Re-check here, not only when `show` scheduled the turn: the
                // user may have switched apps between ordering the panel front and this turn.
                if !settings_may_take_keys(mode, SettingsKeyTrigger::Open, active) {
                    gate::trace_mark("dk_declined");
                    diag::event(Level::Info, "settings.key")
                        .field("stage", "open")
                        .field("active", active)
                        .field("decision", "keys_stay_with_user_app")
                        .emit();
                    return;
                }
                if let Some(window) = self
                    .ivars()
                    .ui
                    .borrow()
                    .as_ref()
                    .map(|ui| ui.window.clone())
                {
                    gate::trace_mark("make_key_begin");
                    let started = gate::StageClock::start();
                    window.allow_key_request();
                    window.makeKeyWindow();
                    let us = started.elapsed().as_micros() as u64;
                    if !window.isKeyWindow() {
                        window.deny_key_request();
                    }
                    gate::note_build_stage_clock("make_key", us, &started);
                    gate::trace_mark("make_key_done");
                    // Activation is a WindowServer round-trip after the window is already
                    // visible; it is a measured, accepted step (<=8 ms), not part of the
                    // interaction gap window.
                    gate::reset_tick_window_if_armed();
                }
                gate::trace_mark("dk_exit");
            });
        }

        #[unsafe(method(menuTrackingEnded:))]
        fn menu_tracking_ended(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("menu_tracking_ended", || {
                self.activate_after_menu();
            });
        }

        #[unsafe(method(reduceMotionChanged:))]
        fn reduce_motion_changed(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("reduce_motion_changed", || {
            let reduced = views::reduce_motion_enabled();
            self.ivars().reduced_motion.set(reduced);
            self.apply_snapshot();
            });
        }

        #[unsafe(method(clipBoundsChanged:))]
        fn clip_bounds_changed(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("clip_bounds_changed", || {
                // This notification is posted synchronously from inside `setDocumentView:` and
                // from scroll/layout. Never read or mutate Settings state on this stack: coalesce
                // and let the next run-loop turn apply the scroll edge.
                if !self.ivars().scroll_edge_pending.replace(true)
                    && let Some(controller) = self.retain_self()
                {
                    scheduler::schedule_keyed_next_turn(
                        self.schedule_scope(),
                        KEY_SCROLL_EDGE,
                        move || {
                            controller.run_deferred_scroll_edge();
                        },
                    );
                }
            });
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("window_did_resize", || {
            self.sync_page_layout_modes();
            if let Some(ui) = self.ivars().ui.borrow().as_ref() {
                sync_page_frames(ui);
            }
            self.apply_snapshot();
            self.update_scroll_edge();
            if self.ivars().status.is_open() {
                self.schedule_geometry_resize();
            }
            });
        }
    }
);

impl SettingsWindowController {
    fn new(mtm: MainThreadMarker, request: &SettingsRequest) -> Result<Retained<Self>, String> {
        let status = SettingsWindowStatus::default();
        let id = WINDOW_ID.fetch_add(1, Ordering::Relaxed) + 1;
        LIVE_CONTROLLERS.fetch_add(1, Ordering::Relaxed);
        let this = mtm.alloc().set_ivars(ControllerIvars {
            id,
            schedule_scope: scheduler::alloc_scope(),
            qa_force_active: Cell::new(false),
            open_mode: Cell::new(SettingsOpenMode::Background),
            qa_menu: RefCell::new(None),
            qa_menu_path: RefCell::new(None),
            status: status.clone(),
            session: RefCell::new(SettingsSession::new(request.config.clone())),
            ui: RefCell::new(None),
            on_close: RefCell::new(Some(request.on_close.clone())),
            on_focus_change: Some(request.on_focus_change.clone()),
            on_recheck_calendar: RefCell::new(Some(request.on_recheck_calendar.clone())),
            clock: Instant::now(),
            reduced_motion: Cell::new(views::reduce_motion_enabled()),
            suppress_selection: Cell::new(false),
            initial_pane: Cell::new(0),
            activation_done: Cell::new(false),
            last_memory_presentation: RefCell::new(None),
            build: RefCell::new(None),
            page_build: RefCell::new(None),
            build_generation: Cell::new(0),
            key_generation: Cell::new(0),
            telemetry_queue: RefCell::new(None),
            telemetry_samplers: RefCell::new(None),
            telemetry_in_flight: Cell::new(false),
            telemetry_seq: Cell::new(0),
            park_before: Cell::new(None),
            park_feedback_until: Cell::new(None),
            scroll_edge_pending: Cell::new(false),
            preview_runs: Cell::new(0),
            last_memory_prewarm: Cell::new(None),
            preview_started: Cell::new(None),
            preview_duration: Cell::new(0.0),
            preview_restore_key: Cell::new(false),
            skip_memory_update_once: Cell::new(false),
            last_geometry: RefCell::new(None),
            observer_count: Cell::new(0),
            stress: RefCell::new(None),
            stress_timer: RefCell::new(None),
        });
        // SAFETY: Initializing the allocated NSObject subclass.
        let controller: Retained<Self> = unsafe { msg_send![super(this), init] };
        Ok(controller)
    }

    fn schedule_scope(&self) -> ScheduleScope {
        self.ivars().schedule_scope
    }

    fn retain_self(&self) -> Option<Retained<Self>> {
        // SAFETY: `self` is a live main-thread controller; the retained +1 is owned by one
        // main-thread scheduler task and dropped immediately on fire, cancel or scope
        // invalidation (close/reopen).
        unsafe { Retained::retain(self as *const Self as *mut Self) }
    }

    /// Bumps the controller's scheduler scope and build generation so every stale deferred
    /// step, timer or in-flight page build from a prior open/reopen is dropped immediately.
    fn invalidate_scheduled_work(&self, reason: &'static str) {
        let _ = scheduler::invalidate_scope(self.schedule_scope());
        self.ivars().scroll_edge_pending.set(false);
        if self.ivars().preview_started.take().is_some()
            && let Some(ui) = self.ivars().ui.borrow().as_ref()
            && let Some(general) = ui.general.as_ref()
        {
            general.motion_preview.stop();
        }
        self.ivars().preview_restore_key.set(false);
        self.ivars()
            .build_generation
            .set(self.ivars().build_generation.get().wrapping_add(1));
        if let Some(job) = self.ivars().page_build.borrow_mut().take() {
            self.discard_page_build(job, reason);
        }
    }

    fn run_prebuild_next_pane(&self) {
        if !self.ivars().status.is_open() {
            return;
        }
        // A page build owns the single build slot until its commit; it schedules the next
        // prebuild itself. A second turn must never start a competing build.
        if self.ivars().page_build.borrow().is_some() {
            return;
        }
        gate::trace_mark("prebuild_begin");
        let initial = self.ivars().initial_pane.get();
        let order = [initial, (initial + 1) % 3, (initial + 2) % 3];
        let mut index = None;
        for candidate in order {
            let exists = self
                .ivars()
                .ui
                .borrow()
                .as_ref()
                .is_some_and(|ui| ui.pages[candidate].is_some());
            if !exists {
                index = Some(candidate);
                break;
            }
        }
        if let Some(index) = index {
            let build_start = Instant::now();
            if self.start_page_build(index) {
                let us = build_start.elapsed().as_micros() as u64;
                gate::note_build_stage("pane_build", us);
                diag::event(Level::Debug, "settings.build")
                    .field("stage", "pane")
                    .field("index", index)
                    .field("us", us)
                    .emit();
            }
        } else {
            diag::event(Level::Debug, "settings.build")
                .field("stage", "prebuild_done")
                .emit();
        }
        gate::trace_mark("prebuild_end");
    }

    fn run_telemetry_timer(&self) {
        let now = self.now();
        let active = self.window_is_active();
        let plan = self.ivars().session.borrow_mut().telemetry_due(now, active);
        if let Some(plan) = plan {
            gate::trace_mark("telemetry_timer");
            self.request_telemetry(plan);
        }
        self.restore_park_feedback_if_due(now);
        // The telemetry response applies values and updates only the Memory pane, and only
        // when its formatted presentation changed. This timer must not re-apply the whole
        // window: an unchanged sample has to cost nothing on the main thread.
        self.schedule_timer();
    }

    fn run_preview_finished(&self) {
        self.ivars().preview_started.set(None);
        if let Some(ui) = self.ivars().ui.borrow().as_ref()
            && let Some(general) = ui.general.as_ref()
        {
            general.motion_preview.stop();
        }
    }

    fn run_geometry_resize_due(&self) {
        if self.ivars().status.is_open() {
            self.log_geometry("resize");
        }
    }

    fn run_memory_refresh(&self) {
        if !self.ivars().status.is_open() {
            return;
        }
        let pane = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.pane)
            .unwrap_or(0);
        if pane != 2 {
            return;
        }
        let session = self.ivars().session.borrow();
        let narrow = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .is_some_and(|ui| ui.window.frame().size.width < 900.0);
        gate::trace_mark("memory_update_begin");
        let started = Instant::now();
        if let Some(ui) = self.ivars().ui.borrow().as_ref()
            && let Some(memory) = ui.memory.as_ref()
        {
            pages::update_memory(memory, &session, narrow);
        }
        gate::note_build_stage("memory_update", started.elapsed().as_micros() as u64);
        gate::trace_mark("memory_update_end");
    }

    fn run_preview_rekey(&self) {
        if !self.ivars().preview_restore_key.replace(false) {
            return;
        }
        let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        else {
            return;
        };
        // Re-key only after the notch has collapsed (this timer) and only while the
        // pointer is still over the panel; a click elsewhere means the user moved on.
        let pointer = objc2_app_kit::NSEvent::mouseLocation();
        let frame = window.frame();
        let over_panel = pointer.x >= frame.origin.x
            && pointer.x <= frame.origin.x + frame.size.width
            && pointer.y >= frame.origin.y
            && pointer.y <= frame.origin.y + frame.size.height;
        if crate::shadow_host::active_shadow_level().is_some() {
            return;
        }
        if window.isVisible()
            && !window.isKeyWindow()
            && over_panel
            && settings_may_take_keys(
                self.ivars().open_mode.get(),
                SettingsKeyTrigger::Click,
                app_is_active(),
            )
        {
            window.allow_key_request();
            window.makeKeyWindow();
            if !window.isKeyWindow() {
                window.deny_key_request();
                return;
            }
            diag::event(Level::Info, "settings.preview")
                .field("action", "rekey")
                .emit();
        }
    }

    fn run_deferred_scroll_edge(&self) {
        self.ivars().scroll_edge_pending.set(false);
        self.update_scroll_edge();
        if real_input() {
            let _ = write_real_input_targets();
        }
    }

    /// Builds and shows a window that `open_or_focus` created on a previous turn. The chrome is
    /// built in bounded stages on successive main-queue turns; the initial pane follows the
    /// first frame. Returns without doing anything when the request was cancelled while pending.
    fn configure_and_show(
        &self,
        request: SettingsRequest,
        surface: SurfaceState,
        focused: bool,
    ) -> Result<(), String> {
        crate::settings_window::SETTINGS_WORK_MS.store(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            Ordering::Relaxed,
        );
        // Target 3 is scoped to Settings work: start the 8 ms gap window at the request, not at
        // the harness's earlier status-menu tracking.
        gate::reset_tick_window_if_armed();
        let status = self.ivars().status.clone();
        if !status.is_pending() {
            return Ok(());
        }
        MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        *self.ivars().telemetry_samplers.borrow_mut() = Some((
            request.telemetry_sampler.clone(),
            request.light_sampler.clone(),
        ));
        {
            let mut session = self.ivars().session.borrow_mut();
            session.set_action_sink(request.action_sink);
            session.set_telemetry_sampler(request.telemetry_sampler);
            session.set_light_sampler(request.light_sampler);
            session.model_mut().sync_from_notch_with_surface(
                request.config,
                request.displays,
                request.calendar_auth,
                request.phase,
                surface,
            );
            session.model_mut().sync_media_helper(request.media_helper);
            let now = self.now();
            session.open_on_tab_deferred(request.tab, now);
        }
        let initial_index = tab_index(request.tab);
        self.ivars().initial_pane.set(initial_index);
        *self.ivars().build.borrow_mut() = Some(BuildState {
            stage: BuildStage::Window,
            focused,
            initial_index,
            window: None,
            content: None,
            sidebar: None,
            detail: None,
            sidebar_stack: None,
            table: None,
            table_scroll: None,
            table_row: 0,
            bar_separator: None,
            footer_phase: None,
            footer_dot: None,
            initial_general_draft: None,
            initial_work: None,
        });
        self.advance_build();
        Ok(())
    }

    fn advance_build(&self) {
        let Some(stage) = self
            .ivars()
            .build
            .borrow()
            .as_ref()
            .map(|build| build.stage)
        else {
            return;
        };
        if !self.ivars().status.is_pending() {
            *self.ivars().build.borrow_mut() = None;
            return;
        }
        let started = gate::StageClock::start();
        gate::trace_mark("stage_start");
        let outcome = crate::objc_guard::guarded(
            "build_stage",
            Some(Err(String::from("build stage panicked"))),
            || self.run_build_stage(stage),
        );
        let us = started.elapsed().as_micros() as u64;
        gate::trace_mark("stage_end");
        diag::event(Level::Debug, "settings.build")
            .field("stage", stage.name())
            .field("us", us)
            .emit();
        gate::note_build_stage_clock(stage.name(), us, &started);
        match outcome {
            Some(Ok(next)) => {
                if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
                    build.stage = next;
                }
                if let Some(controller) = self.retain_self() {
                    // Schedule the next build stage on the next main run-loop turn so AppKit
                    // services display-link ticks and events between stages without spawning
                    // threads or coalescing stages into one long main-thread block.
                    scheduler::schedule_keyed_next_turn(
                        self.schedule_scope(),
                        KEY_ADVANCE_BUILD,
                        move || {
                            controller.advance_build_timer(sel!(advanceBuild:), None);
                        },
                    );
                }
            }
            Some(Err(err)) => {
                self.fail_build(&err);
            }
            None => {
                // Stage panicked and was contained; stop the build instead of leaving half a
                // window behind. The controller stays alive through teardown so the close
                // callback can release hover, the restyle hook and the controller slot.
                self.fail_build("build stage panicked");
            }
        }
    }

    /// Aborts a staged build and closes whatever exists: the machine must receive
    /// `SettingsClosed`, `RESTYLE_HOOK` must be released and the controller must not stay
    /// retained forever after a failed or panicking stage.
    fn fail_build(&self, reason: &str) {
        glance_core::diag::event(glance_core::diag::Level::Error, "settings.build_failed")
            .field("reason", reason)
            .emit();
        self.ivars().status.set_pending_open(false);
        *self.ivars().build.borrow_mut() = None;
        self.teardown_and_close();
    }

    fn run_build_stage(&self, stage: BuildStage) -> Option<Result<BuildStage, String>> {
        match stage {
            BuildStage::Window => Some(self.build_window()),
            BuildStage::Content => Some(self.build_content()),
            BuildStage::SidebarHeader => Some(self.build_sidebar_header()),
            BuildStage::SidebarHeaderLayout => Some(self.build_sidebar_header_layout()),
            BuildStage::SidebarTable => Some(self.build_sidebar_table()),
            BuildStage::TableRows => Some(self.build_table_rows()),
            BuildStage::TableLayout => Some(self.build_table_layout()),
            BuildStage::SidebarFooter => Some(self.build_sidebar_footer()),
            BuildStage::SidebarLayout => Some(self.build_sidebar_layout()),
            BuildStage::SidebarLayoutTail => Some(self.build_sidebar_layout_tail()),
            BuildStage::Detail => Some(self.build_detail()),
            BuildStage::Ui => Some(self.build_ui()),
            BuildStage::InitialPaneStart => Some(self.build_initial_pane()),
            BuildStage::InitialPaneFinish => Some(self.build_initial_pane_finish()),
            BuildStage::InitialPaneInstall => Some(self.build_initial_pane_install()),
            BuildStage::InitialPaneLayout => Some(self.build_initial_pane_layout()),
            BuildStage::OrderFront => Some(self.build_order_front()),
            BuildStage::Present => Some(self.build_present()),
            BuildStage::Done => None,
        }
    }

    fn build_window(&self) -> Result<BuildStage, String> {
        gate::trace_mark("window_begin");
        let mtm = MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        let window = match PREBUILT_SHELL.with(|slot| slot.borrow_mut().take()) {
            Some(window) => {
                gate::trace_mark("window_reused");
                window
            }
            None => {
                let window = make_settings_window(mtm);
                gate::trace_mark("window_alloc");
                window
            }
        };
        // The palette can change between launch and open; everything else was applied by
        // `make_settings_window` (including for a pre-created shell).
        window.setBackgroundColor(Some(&theme::palette().canvas.color()));
        if let Some(dark) = theme::qa_dark_override() {
            views::set_window_for_appearance(&window, dark);
        }
        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.window = Some(window);
        }
        gate::trace_mark("window_done");
        Ok(BuildStage::Content)
    }

    fn build_content(&self) -> Result<BuildStage, String> {
        // The window stage is an accepted platform floor (WindowServer NSPanel realization).
        // Start the target-3 gap window after it, so its 16 ms + following turn is measured by
        // the window-stage ceiling instead of as an interaction gap.
        gate::reset_tick_window_if_armed();
        let mtm = MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        let window = {
            let build = self.ivars().build.borrow();
            build
                .as_ref()
                .and_then(|build| build.window.clone())
                .ok_or_else(|| String::from("no window"))?
        };
        let sidebar = views::Panel::new(mtm, views::PanelStyle::Sidebar);
        let detail = views::Panel::new(mtm, views::PanelStyle::Canvas);
        let content = views::Panel::new(mtm, views::PanelStyle::Canvas);
        content.setFrame(NSRect::new(
            NSPoint::ZERO,
            NSSize::new(WINDOW_MIN_W, WINDOW_DEFAULT_H),
        ));
        sidebar.setFrame(NSRect::new(
            NSPoint::ZERO,
            NSSize::new(SIDEBAR_WIDTH, WINDOW_DEFAULT_H),
        ));
        sidebar.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable);
        detail.setFrame(NSRect::new(
            NSPoint::new(SIDEBAR_WIDTH, 0.0),
            NSSize::new(WINDOW_MIN_W - SIDEBAR_WIDTH, WINDOW_DEFAULT_H),
        ));
        detail.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        content.setTranslatesAutoresizingMaskIntoConstraints(true);
        sidebar.setTranslatesAutoresizingMaskIntoConstraints(true);
        detail.setTranslatesAutoresizingMaskIntoConstraints(true);
        content.addSubview(&sidebar);
        // The sidebar's 1 pt trailing hairline used to be part of the sidebar panel's drawRect.
        // It is a separate layer-backed panel now so the sidebar never draws through Core
        // Graphics (which makes Core Animation acquire its accelerated-CG Metal renderer).
        let sidebar_edge = views::Panel::new(mtm, views::PanelStyle::Hairline);
        sidebar_edge.setFrame(NSRect::new(
            NSPoint::new(SIDEBAR_WIDTH - 1.0, 0.0),
            NSSize::new(1.0, WINDOW_DEFAULT_H),
        ));
        sidebar_edge.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        sidebar.addSubview(&sidebar_edge);
        content.addSubview(&detail);
        content.setWantsLayer(false);
        window.setContentView(Some(&content));
        window.setContentSize(NSSize::new(WINDOW_MIN_W, WINDOW_DEFAULT_H));
        {
            let frame = window.frame();
            window.setFrameOrigin(initial_settings_origin(mtm, frame.size));
        }

        window.setDelegate(Some(ProtocolObject::from_ref(self)));
        window.setAutorecalculatesKeyViewLoop(false);
        // Initialize the window's constraint engine while the content view is still empty. The
        // first solve over a populated sidebar was a 29 ms implicit turn.
        gate::trace_mark("content_layout_begin");
        content.layoutSubtreeIfNeeded();
        gate::trace_mark("content_layout_done");
        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.content = Some(content);
            build.sidebar = Some(sidebar);
            build.detail = Some(detail);
        }
        Ok(BuildStage::SidebarHeader)
    }

    fn build_sidebar_header(&self) -> Result<BuildStage, String> {
        gate::trace_mark("header_begin");
        let mtm = MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        let (sidebar, window) = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            (
                build
                    .sidebar
                    .clone()
                    .ok_or_else(|| String::from("no sidebar"))?,
                build
                    .window
                    .clone()
                    .ok_or_else(|| String::from("no window"))?,
            )
        };
        let (content_top, _content_bottom) = content_layout_anchors(&window)?;
        let sidebar_stack = views::vstack(mtm, 0.0);
        sidebar.addSubview(&sidebar_stack);
        sidebar_stack.setTranslatesAutoresizingMaskIntoConstraints(false);
        sidebar_stack
            .topAnchor()
            .constraintEqualToAnchor_constant(&content_top, 8.0)
            .setActive(true);
        sidebar_stack
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&sidebar.leadingAnchor(), 16.0)
            .setActive(true);
        sidebar
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&sidebar_stack.bottomAnchor(), 16.0)
            .setActive(true);
        sidebar
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&sidebar_stack.trailingAnchor(), 16.0)
            .setActive(true);
        gate::trace_mark("header_stack");

        let brand_row = views::hstack(mtm, 4.5);
        let mark = views::LogoView::new(mtm);
        gate::trace_mark("header_logo");
        let mark_super: Retained<NSView> =
            Retained::into_super(Retained::into_super(Retained::into_super(mark.clone())));
        let brand_text = views::vstack(mtm, 1.0);
        let brand = views::text(mtm, "Glance", 14.0, theme::semibold(), theme::Ink::Primary);
        let version = views::text(
            mtm,
            &format!("Version {APP_VERSION_LABEL}"),
            10.0,
            theme::regular(),
            theme::Ink::Tertiary,
        );
        gate::trace_mark("header_text");
        brand_text.addArrangedSubview(&brand);
        brand_text.addArrangedSubview(&version);
        brand_row.addArrangedSubview(&mark_super);
        brand_row.addArrangedSubview(&brand_text);
        let brand_host = NSView::new(mtm);
        brand_host.addSubview(&brand_row);
        views::pin(&brand_row, &brand_host, 0.0, 0.0, 0.0, 0.0);
        brand_host
            .heightAnchor()
            .constraintEqualToConstant(36.0)
            .setActive(true);

        let nav_rule = views::rule(mtm, 0.0);
        sidebar_stack.addArrangedSubview(&brand_host);
        views::add_full(&sidebar_stack, &brand_host);
        sidebar_stack.setCustomSpacing_afterView(22.0, &brand_host);
        gate::trace_mark("header_brand");
        sidebar_stack.addArrangedSubview(&nav_rule);
        views::add_full(&sidebar_stack, &nav_rule);
        sidebar_stack.setCustomSpacing_afterView(12.0, &nav_rule);

        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.sidebar_stack = Some(sidebar_stack);
        }
        gate::trace_mark("header_done");
        Ok(BuildStage::SidebarHeaderLayout)
    }

    fn build_sidebar_header_layout(&self) -> Result<BuildStage, String> {
        let sidebar_stack = {
            let build = self.ivars().build.borrow();
            build
                .as_ref()
                .and_then(|build| build.sidebar_stack.clone())
                .ok_or_else(|| String::from("no sidebar stack"))?
        };
        // The first sidebar layout was a 29 ms implicit turn when left to the run loop. Do it
        // here in its own bounded stage so header construction and layout each stay under 4 ms.
        gate::trace_mark("header_layout_begin");
        sidebar_stack.layoutSubtreeIfNeeded();
        gate::trace_mark("header_layout_done");
        Ok(BuildStage::SidebarTable)
    }

    fn build_sidebar_table(&self) -> Result<BuildStage, String> {
        gate::trace_mark("table_begin");
        let mtm = MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        let table = NSTableView::new(mtm);
        // SAFETY: `SidebarTable` is a runtime subclass of NSTableView with no extra ivars, so
        // swapping the class on the freshly created instance is layout-compatible.
        unsafe {
            AnyObject::set_class(&table, views::SidebarTable::class());
        }
        views::set_identifier(&table, "sidebar");
        table.setStyle(NSTableViewStyle::Plain);
        table.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::None);
        table.setHeaderView(None);
        // Fixed-height rows: no automatic row-height measurement and no full-table layout pass.
        table.setUsesAutomaticRowHeights(false);
        table.setRowHeight(30.0);
        table.setIntercellSpacing(NSSize::new(0.0, 2.0));
        table.setBackgroundColor(&NSColor::clearColor());
        table.setAllowsEmptySelection(false);
        table.setAllowsMultipleSelection(false);
        table.setUsesAlternatingRowBackgroundColors(false);
        let column = objc2_app_kit::NSTableColumn::initWithIdentifier(
            objc2_app_kit::NSTableColumn::alloc(mtm),
            &NSString::from_str("pane"),
        );
        column.setWidth(190.0);
        table.addTableColumn(&column);
        table.setColumnAutoresizingStyle(
            objc2_app_kit::NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle,
        );
        // SAFETY: The controller implements both protocols and outlives the table.
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(self)));
            table.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        let table_scroll = NSScrollView::new(mtm);
        table_scroll.setHasVerticalScroller(false);
        table_scroll.setHasHorizontalScroller(false);
        table_scroll.setBorderType(objc2_app_kit::NSBorderType::NoBorder);
        table_scroll.setDrawsBackground(false);
        table_scroll.setDocumentView(Some(&table));
        gate::trace_mark("table_view");
        table_scroll.setContentHuggingPriority_forOrientation(
            objc2_app_kit::NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Vertical,
        );
        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.table = Some(table);
            build.table_scroll = Some(table_scroll);
        }
        gate::trace_mark("table_done");
        Ok(BuildStage::TableRows)
    }

    fn build_table_rows(&self) -> Result<BuildStage, String> {
        let (table, row) = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            (
                build
                    .table
                    .clone()
                    .ok_or_else(|| String::from("no table"))?,
                build.table_row,
            )
        };
        // Realize one row per run-loop turn. The first table layout otherwise creates all row
        // views, cells and their layers in one 30 ms block on the next turn.
        let _ = table.viewAtColumn_row_makeIfNecessary(0, row as isize, true);
        if let Some(row_view) = table.rowViewAtRow_makeIfNecessary(row as isize, true) {
            row_view.displayIfNeeded();
        }
        gate::trace_mark("table_row");
        let next = row + 1;
        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.table_row = next;
        }
        if next < 3 {
            Ok(BuildStage::TableRows)
        } else {
            Ok(BuildStage::TableLayout)
        }
    }

    fn build_table_layout(&self) -> Result<BuildStage, String> {
        gate::trace_mark("table_layout_begin");
        let (sidebar_stack, table_scroll) = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            (
                build
                    .sidebar_stack
                    .clone()
                    .ok_or_else(|| String::from("no sidebar stack"))?,
                build
                    .table_scroll
                    .clone()
                    .ok_or_else(|| String::from("no table scroll"))?,
            )
        };
        // Attach only after the row views exist. The first table layout then has no row/cell
        // construction to do; it stays a small layout unit instead of a 5-6 ms block.
        sidebar_stack.addArrangedSubview(&table_scroll);
        views::add_full(&sidebar_stack, &table_scroll);
        table_scroll
            .heightAnchor()
            .constraintGreaterThanOrEqualToConstant(120.0)
            .setActive(true);
        table_scroll.layoutSubtreeIfNeeded();
        gate::trace_mark("table_layout_done");
        Ok(BuildStage::SidebarFooter)
    }

    fn build_sidebar_footer(&self) -> Result<BuildStage, String> {
        gate::trace_mark("footer_begin");
        let mtm = MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        let (sidebar_stack, palette) = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            (
                build
                    .sidebar_stack
                    .clone()
                    .ok_or_else(|| String::from("no sidebar stack"))?,
                theme::palette(),
            )
        };
        let footer_rule = views::rule(mtm, 0.0);
        let footer = views::vstack(mtm, 5.0);
        let footer_status = views::hstack(mtm, 7.0);
        let footer_dot = NSBox::new(mtm);
        footer_dot.setBoxType(objc2_app_kit::NSBoxType::Custom);
        footer_dot.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
        footer_dot.setBorderWidth(0.0);
        footer_dot.setCornerRadius(3.0);
        footer_dot.setFillColor(
            &phase_dot_color(palette, self.ivars().session.borrow().model().notch_phase()).color(),
        );
        footer_dot.setTransparent(false);
        footer_dot
            .widthAnchor()
            .constraintEqualToConstant(6.0)
            .setActive(true);
        footer_dot
            .heightAnchor()
            .constraintEqualToConstant(6.0)
            .setActive(true);
        let footer_phase = views::text(
            mtm,
            phase_label(self.ivars().session.borrow().model().notch_phase()),
            11.0,
            theme::medium(),
            theme::Ink::Secondary,
        );
        footer_status.addArrangedSubview(&footer_dot);
        footer_status.addArrangedSubview(&footer_phase);
        footer.addArrangedSubview(&footer_status);
        footer.setContentHuggingPriority_forOrientation(
            objc2_app_kit::NSLayoutPriorityDefaultHigh,
            NSLayoutConstraintOrientation::Vertical,
        );
        sidebar_stack.addArrangedSubview(&footer_rule);
        views::add_full(&sidebar_stack, &footer_rule);
        sidebar_stack.setCustomSpacing_afterView(12.0, &footer_rule);
        sidebar_stack.addArrangedSubview(&footer);
        views::add_full(&sidebar_stack, &footer);
        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.footer_phase = Some(footer_phase);
            build.footer_dot = Some(footer_dot);
        }
        gate::trace_mark("footer_done");
        Ok(BuildStage::SidebarLayout)
    }

    fn build_sidebar_layout(&self) -> Result<BuildStage, String> {
        gate::trace_mark("table_layout_begin");
        let sidebar_stack = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            build
                .sidebar_stack
                .clone()
                .ok_or_else(|| String::from("no sidebar stack"))?
        };
        for subview in sidebar_stack.subviews().iter().take(3) {
            subview.layoutSubtreeIfNeeded();
        }
        gate::trace_mark("table_layout_children");
        Ok(BuildStage::SidebarLayoutTail)
    }

    fn build_sidebar_layout_tail(&self) -> Result<BuildStage, String> {
        let (sidebar_stack, sidebar, content) = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            (
                build
                    .sidebar_stack
                    .clone()
                    .ok_or_else(|| String::from("no sidebar stack"))?,
                build
                    .sidebar
                    .clone()
                    .ok_or_else(|| String::from("no sidebar"))?,
                build
                    .content
                    .clone()
                    .ok_or_else(|| String::from("no content"))?,
            )
        };
        for subview in sidebar_stack.subviews().iter().skip(3) {
            subview.layoutSubtreeIfNeeded();
        }
        gate::trace_mark("table_layout_children_tail");
        sidebar_stack.layoutSubtreeIfNeeded();
        gate::trace_mark("table_layout_stack");
        sidebar.layoutSubtreeIfNeeded();
        gate::trace_mark("table_layout_sidebar");
        content.layoutSubtreeIfNeeded();
        gate::trace_mark("table_layout_content");
        gate::trace_mark("table_layout_done");
        Ok(BuildStage::Detail)
    }

    fn build_detail(&self) -> Result<BuildStage, String> {
        gate::trace_mark("detail_begin");
        let mtm = MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        let (detail, content, sidebar, window) = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            (
                build
                    .detail
                    .clone()
                    .ok_or_else(|| String::from("no detail"))?,
                build
                    .content
                    .clone()
                    .ok_or_else(|| String::from("no content"))?,
                build
                    .sidebar
                    .clone()
                    .ok_or_else(|| String::from("no sidebar"))?,
                build
                    .window
                    .clone()
                    .ok_or_else(|| String::from("no window"))?,
            )
        };
        // The titlebar band is part of the panel, not of the content view: `FullSizeContentView`
        // lets the content view cover the traffic lights, while `contentLayoutGuide` is the
        // contentLayoutRect below them. All band-relative geometry follows the guide, so a
        // resize or a titlebar change re-solves it without a titlebar-height constant.
        let (content_top, _content_bottom) = content_layout_anchors(&window)?;
        let bar_separator = views::Panel::new(mtm, views::PanelStyle::Hairline);
        detail.addSubview(&bar_separator);
        bar_separator.setTranslatesAutoresizingMaskIntoConstraints(false);
        bar_separator
            .topAnchor()
            .constraintEqualToAnchor(&content_top)
            .setActive(true);
        bar_separator
            .leadingAnchor()
            .constraintEqualToAnchor(&detail.leadingAnchor())
            .setActive(true);
        detail
            .trailingAnchor()
            .constraintEqualToAnchor(&bar_separator.trailingAnchor())
            .setActive(true);
        bar_separator
            .heightAnchor()
            .constraintEqualToConstant(1.0)
            .setActive(true);
        bar_separator.setHidden(true);

        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.bar_separator = Some(bar_separator);
        }
        // Force the first layout inside a measured stage instead of letting AppKit do it on
        // the next run-loop turn (where it showed up as a 14 ms tick gap). The sub-marks say
        // which subtree carries the cost and whether it needs splitting.
        gate::trace_mark("detail_layout_begin");
        sidebar.layoutSubtreeIfNeeded();
        gate::trace_mark("detail_layout_sidebar");
        detail.layoutSubtreeIfNeeded();
        gate::trace_mark("detail_layout_detail");
        content.layoutSubtreeIfNeeded();
        gate::trace_mark("detail_layout_content");
        gate::trace_mark("detail_done");
        Ok(BuildStage::Ui)
    }

    fn build_ui(&self) -> Result<BuildStage, String> {
        let (window, table, bar_separator, footer_phase, footer_dot, detail) = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            (
                build
                    .window
                    .clone()
                    .ok_or_else(|| String::from("no window"))?,
                build
                    .table
                    .clone()
                    .ok_or_else(|| String::from("no table"))?,
                build
                    .bar_separator
                    .clone()
                    .ok_or_else(|| String::from("no separator"))?,
                build
                    .footer_phase
                    .clone()
                    .ok_or_else(|| String::from("no phase"))?,
                build
                    .footer_dot
                    .clone()
                    .ok_or_else(|| String::from("no dot"))?,
                build
                    .detail
                    .clone()
                    .ok_or_else(|| String::from("no detail"))?,
            )
        };
        let pages: [Option<Retained<NSView>>; 3] = std::array::from_fn(|_| None);
        let scrolls: [Option<Retained<NSScrollView>>; 3] = std::array::from_fn(|_| None);
        let focus_chains: [Vec<Retained<NSView>>; 3] = std::array::from_fn(|_| Vec::new());
        *self.ivars().ui.borrow_mut() = Some(Ui {
            window,
            table,
            bar_separator,
            sidebar_phase: footer_phase,
            sidebar_phase_dot: footer_dot,
            detail,
            page_scroll: None,
            pages,
            scrolls,
            pane: usize::MAX,
            general: None,
            media: None,
            memory: None,
            focus_chains,
        });
        // SAFETY: Retaining the controller for the restyle hook; `clear_theme_registry` drops it
        // on close, so it cannot outlive the window.
        let controller = unsafe { Retained::retain(self as *const Self as *mut Self) }
            .ok_or_else(|| String::from("controller retain failed"))?;
        views::install_restyle_hook(Box::new(move || controller.appearance_restyle()));
        views::install_reduce_motion_observer(self, sel!(reduceMotionChanged:));
        self.ivars().observer_count.set(2);
        Ok(BuildStage::InitialPaneStart)
    }

    /// Starts building the pane the window opens on while the window is still hidden, splitting
    /// view construction, scroll installation and the subtree layout solve into bounded turns so
    /// no pre-show turn rides the 28 ms ceiling even on battery.
    fn build_initial_pane(&self) -> Result<BuildStage, String> {
        gate::trace_mark("initial_pane_begin");
        let mtm = MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        let index = self.ivars().initial_pane.get();
        // Pin the designed size before the initial pane is built. AppKit fits a staged window
        // to its content between build turns; a pane laid out while the window is mid-fit
        // inherits the fitting height. The window is fresh here, so this cannot reset a size
        // the user chose (REG-145: a reopen never reaches this path).
        if let Some(window) = self
            .ivars()
            .build
            .borrow()
            .as_ref()
            .and_then(|build| build.window.clone())
        {
            window.setContentSize(NSSize::new(WINDOW_MIN_W, WINDOW_DEFAULT_H));
        }
        if index == 0 {
            gate::trace_mark("pane_build_begin");
            let draft = {
                let session = self.ivars().session.borrow();
                pages::start_general(mtm, self, &session)
            };
            if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
                build.initial_general_draft = Some(draft);
            }
            return Ok(BuildStage::InitialPaneFinish);
        }
        let Some(work) = self.construct_page_work(index) else {
            return Ok(BuildStage::OrderFront);
        };
        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.initial_work = Some(work);
        }
        Ok(BuildStage::InitialPaneInstall)
    }

    fn build_initial_pane_finish(&self) -> Result<BuildStage, String> {
        let mtm = MainThreadMarker::new().ok_or_else(|| String::from("not main thread"))?;
        let draft = self
            .ivars()
            .build
            .borrow_mut()
            .as_mut()
            .and_then(|build| build.initial_general_draft.take())
            .ok_or_else(|| String::from("missing initial general draft"))?;
        let (view, handles) = {
            let session = self.ivars().session.borrow();
            pages::finish_general(draft, mtm, self, &session)
        };
        gate::trace_mark("pane_built");
        let Some(work) = self.wrap_page_work(mtm, 0, view, Some(handles), None, None) else {
            return Ok(BuildStage::OrderFront);
        };
        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.initial_work = Some(work);
        }
        Ok(BuildStage::InitialPaneInstall)
    }

    fn build_initial_pane_install(&self) -> Result<BuildStage, String> {
        let work = self
            .ivars()
            .build
            .borrow_mut()
            .as_mut()
            .and_then(|build| build.initial_work.take())
            .ok_or_else(|| String::from("missing initial pane work"))?;
        let ok = self.layout_page_work(&work, true);
        if !ok {
            self.unobserve_scroll_edge(&work.scroll);
            work.scroll.removeFromSuperview();
            return Ok(BuildStage::OrderFront);
        }
        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.initial_work = Some(work);
        }
        Ok(BuildStage::InitialPaneLayout)
    }

    fn build_initial_pane_layout(&self) -> Result<BuildStage, String> {
        let index = self.ivars().initial_pane.get();
        let work = self
            .ivars()
            .build
            .borrow_mut()
            .as_mut()
            .and_then(|build| build.initial_work.take())
            .ok_or_else(|| String::from("missing initial pane work"))?;
        if !self.layout_page_work(&work, false) {
            self.unobserve_scroll_edge(&work.scroll);
            work.scroll.removeFromSuperview();
            return Ok(BuildStage::OrderFront);
        }
        if !self.commit_page_work(work) {
            return Ok(BuildStage::OrderFront);
        }
        self.attach_page(index);
        self.install_focus_chain(index);
        gate::trace_mark("initial_pane_done");
        Ok(BuildStage::OrderFront)
    }

    fn build_order_front(&self) -> Result<BuildStage, String> {
        // The pre-show initial-pane block is measured by its own accepted ceiling; the
        // interaction gap window starts at the visible stage.
        gate::reset_tick_window_if_armed();
        gate::trace_mark("of_begin");
        let (window, table, initial_index) = {
            let build = self.ivars().build.borrow();
            let build = build.as_ref().ok_or_else(|| String::from("no build"))?;
            (
                build
                    .window
                    .clone()
                    .ok_or_else(|| String::from("no window"))?,
                build
                    .table
                    .clone()
                    .ok_or_else(|| String::from("no table"))?,
                build.initial_index,
            )
        };
        self.select_row(initial_index);
        gate::trace_mark("of_selected");
        window.setInitialFirstResponder(Some(&table));
        let _ = window.makeFirstResponder(Some(&table));
        self.apply_snapshot();
        gate::trace_mark("of_snapshot");
        self.publish_status();
        self.schedule_timer();
        self.ivars()
            .status
            .set_window_number(Some(window.windowNumber() as i64));
        gate::trace_mark("of_done");
        Ok(BuildStage::Present)
    }

    fn build_present(&self) -> Result<BuildStage, String> {
        let focused = {
            let build = self.ivars().build.borrow();
            build.as_ref().map(|build| build.focused).unwrap_or(false)
        };
        self.show(focused);
        self.ivars().status.set_pending_open(false);
        *self.ivars().build.borrow_mut() = None;
        gate::trace_mark("present_done");
        Ok(BuildStage::Done)
    }

    /// Activates once, after the menu event loop has ended (or the fallback timer fires).
    fn activate_after_menu(&self) {
        if self.ivars().activation_done.replace(true) {
            return;
        }
        if crate::shadow_host::active_shadow_level().is_some() {
            if let Some(window) = self
                .ivars()
                .ui
                .borrow()
                .as_ref()
                .map(|ui| ui.window.clone())
            {
                window.orderFrontRegardless();
            }
            return;
        }
        let _ = focus::activate_settings_app();
        if let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
            && settings_may_take_keys(
                open_mode_from_focused(true),
                SettingsKeyTrigger::Open,
                app_is_active(),
            )
        {
            window.allow_key_request();
            window.makeKeyWindow();
            if !window.isKeyWindow() {
                window.deny_key_request();
            }
        }
        scheduler::schedule_keyed_after(
            Duration::from_millis(150),
            self.schedule_scope(),
            KEY_ACTIVATE_RETRY,
            || {
                if let Some(mtm) = MainThreadMarker::new()
                    && !NSApplication::sharedApplication(mtm).isActive()
                {
                    let _ = focus::activate_settings_app();
                }
            },
        );
    }

    fn request_telemetry(&self, plan: TelemetryPlan) {
        if self.ivars().telemetry_in_flight.get() {
            return;
        }
        let samplers = self.ivars().telemetry_samplers.borrow().clone();
        let Some((full, light)) = samplers else {
            return;
        };
        if self.ivars().telemetry_queue.borrow().is_none() {
            *self.ivars().telemetry_queue.borrow_mut() =
                Some(telemetry::TelemetryQueue::start(full, light));
        }
        let request = match plan {
            TelemetryPlan::Full => {
                let seq = self.ivars().telemetry_seq.get().wrapping_add(1);
                self.ivars().telemetry_seq.set(seq);
                telemetry::Request::Full {
                    phase: self.ivars().session.borrow().model().notch_phase(),
                    seq,
                }
            }
            TelemetryPlan::Light => telemetry::Request::Light,
        };
        let sent = self
            .ivars()
            .telemetry_queue
            .borrow()
            .as_ref()
            .is_some_and(|queue| queue.request(request));
        self.ivars().telemetry_in_flight.set(sent);
    }

    fn apply_telemetry_response(&self, response: telemetry::Response) {
        self.ivars().telemetry_in_flight.set(false);
        if !self.ivars().status.is_open() || self.ivars().ui.borrow().is_none() {
            return;
        }
        {
            let mut session = self.ivars().session.borrow_mut();
            match response {
                telemetry::Response::Full(sample) => {
                    session.apply_full_sample(sample);
                }
                telemetry::Response::Light(usage) => {
                    session.apply_light_sample(usage);
                }
            }
        }
        // Compare the *formatted* presentation (0.1 MB, 0.01 %, fds, bar fraction). Raw bytes
        // change every sample; only a visible text/bar change may touch a view.
        let presentation = {
            let session = self.ivars().session.borrow();
            memory_presentation(&session)
        };
        let changed = self
            .ivars()
            .last_memory_presentation
            .borrow()
            .as_ref()
            .is_none_or(|last| *last != presentation);
        if changed {
            *self.ivars().last_memory_presentation.borrow_mut() = Some(presentation);
            self.publish_status();
            // Never draw telemetry text on the sample/click turn: coalesce into the Memory
            // refresh timer. A 2.5 s settle landing next to a switch was rasterising glyphs on
            // the main thread and missing the next frame.
            self.schedule_memory_refresh();
        }
        self.schedule_timer();
    }

    fn stop_telemetry_queue(&self) {
        self.ivars().telemetry_in_flight.set(false);
        if let Some(mut queue) = self.ivars().telemetry_queue.borrow_mut().take() {
            queue.stop();
        }
    }

    fn now(&self) -> f64 {
        self.ivars().clock.elapsed().as_secs_f64()
    }

    pub(crate) fn reduced_motion(&self) -> bool {
        self.ivars().reduced_motion.get()
    }

    fn window_is_active(&self) -> bool {
        if self.ivars().qa_force_active.get() {
            return true;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        NSApplication::sharedApplication(mtm).isActive()
            && self
                .ivars()
                .ui
                .borrow()
                .as_ref()
                .is_some_and(|ui| ui.window.isKeyWindow())
    }

    fn nudge_hover(&self, direction: f64) {
        let current = self
            .ivars()
            .session
            .borrow()
            .model()
            .config()
            .hover_delay_ms;
        let descriptor = settings_registry::descriptor(SettingId::HoverDelayMs);
        let (min, max) = descriptor
            .unsigned_bounds()
            .unwrap_or((HOVER_DELAY_MS_MIN, HOVER_DELAY_MS_MAX));
        let step = descriptor.slider_step().unwrap_or(HOVER_DELAY_STEP_MS) as f64;
        let next = (current as f64 + direction * step).clamp(min as f64, max as f64) as u64;
        self.ivars().session.borrow_mut().set_hover_delay_ms(next);
        self.refresh_after_change();
    }

    fn refresh_after_change(&self) {
        diag::event(Level::Info, "settings.action")
            .field(
                "tab",
                self.ivars().session.borrow().model().active_tab() as u8,
            )
            .field("hash", qa_state_fingerprint())
            .emit();
        self.ivars().session.borrow_mut().model_mut();
        self.apply_snapshot();
        self.publish_status();
        self.schedule_timer();
    }

    fn preview_motion(&self) {
        if self.ivars().reduced_motion.get() {
            diag::event(Level::Debug, "settings.preview")
                .field("action", "skip")
                .field("reason", "reduced-motion")
                .emit();
            return;
        }
        gate::note_preview();
        diag::event(Level::Info, "settings.preview")
            .field("action", "start")
            .emit();
        let duration = self
            .ivars()
            .session
            .borrow()
            .preview_motion_duration(false)
            .clamp(0.12, 2.4);
        self.ivars()
            .preview_runs
            .set(self.ivars().preview_runs.get() + 1);
        self.ivars().session.borrow_mut().preview_notch();
        let spring = self.ivars().session.borrow().motion_spec(false).notch_enter;
        if let Some(ui) = self.ivars().ui.borrow().as_ref()
            && let Some(general) = ui.general.as_ref()
        {
            general
                .motion_preview
                .animate(duration, f64::from(spring.bounce));
        }
        self.ivars().preview_started.set(Some(Instant::now()));
        self.ivars().preview_duration.set(duration);
        self.ivars().preview_restore_key.set(
            self.ivars()
                .ui
                .borrow()
                .as_ref()
                .is_some_and(|ui| ui.window.isKeyWindow()),
        );
        let scope = self.schedule_scope();
        scheduler::cancel_key(scope, KEY_PREVIEW_FINISHED);
        scheduler::cancel_key(scope, KEY_MEMORY_REFRESH);
        scheduler::cancel_key(scope, KEY_PREVIEW_REKEY);
        // The real-notch preview takes key while it expands. Re-key the panel only after the
        // notch has finished collapsing, and only if the pointer is still over the panel.
        let exit = f64::from(
            self.ivars()
                .session
                .borrow()
                .motion_spec(false)
                .notch_exit
                .duration,
        );
        if let Some(controller) = self.retain_self() {
            scheduler::schedule_keyed_after(
                Duration::from_secs_f64((duration + exit + 0.25).max(0.0)),
                scope,
                KEY_PREVIEW_REKEY,
                move || {
                    controller.run_preview_rekey();
                },
            );
        }
        // One one-shot deadline only, to clear the running flag; the spring itself is animated
        // by Core Animation in the window server.
        if let Some(controller) = self.retain_self() {
            scheduler::schedule_keyed_after(
                Duration::from_secs_f64(duration.max(0.0)),
                scope,
                KEY_PREVIEW_FINISHED,
                move || {
                    controller.run_preview_finished();
                },
            );
        }
    }

    fn maybe_show_park_feedback(&self) {
        let Some(before) = self.ivars().park_before.get() else {
            return;
        };
        let current = self
            .ivars()
            .session
            .borrow()
            .model()
            .telemetry()
            .footprint_bytes
            .min(before);
        if current >= before {
            return;
        }
        let freed_mb = (before - current) as f64 / glance_core::telemetry::MIB;
        if let Some(ui) = self.ivars().ui.borrow().as_ref()
            && let Some(memory) = ui.memory.as_ref()
        {
            memory
                .park_caption
                .set_text(&format!("Freed {freed_mb:.1} MB · driver parked"));
            memory
                .park_caption_detail
                .set_text("Glance reopens instantly.");
        }
        self.ivars().park_feedback_until.set(Some(self.now() + 2.0));
        self.ivars().park_before.set(None);
    }

    fn restore_park_feedback_if_due(&self, now: f64) {
        let Some(until) = self.ivars().park_feedback_until.get() else {
            return;
        };
        if now < until {
            return;
        }
        self.ivars().park_feedback_until.set(None);
        if let Some(ui) = self.ivars().ui.borrow().as_ref()
            && let Some(memory) = ui.memory.as_ref()
        {
            memory
                .park_caption
                .set_text("Frees cached memory and parks the driver.");
            memory
                .park_caption_detail
                .set_text("Glance reopens instantly.");
        }
    }

    fn apply_snapshot(&self) {
        let session = self.ivars().session.borrow();
        let reduced = self.ivars().reduced_motion.get();
        let motion = motion_presentation(session.model(), reduced);
        let display = display_selection(session.model());
        let labels: Vec<String> = display
            .options
            .iter()
            .map(|option| option.label.clone())
            .collect();
        let phase = session.model().notch_phase();
        let palette = theme::palette();
        if let Some(ui) = self.ivars().ui.borrow().as_ref() {
            if let Some(general) = ui.general.as_ref() {
                pages::update_general(
                    general,
                    &session,
                    reduced,
                    motion,
                    &labels,
                    display.selected_index,
                );
            }
            if let Some(media) = ui.media.as_ref() {
                pages::update_media(media, &session);
            }
            if let Some(memory) = ui.memory.as_ref()
                && !self.ivars().skip_memory_update_once.get()
            {
                pages::update_memory(memory, &session, ui.window.frame().size.width < 900.0);
            }
            ui.sidebar_phase.set_text(phase_label(phase));
            ui.sidebar_phase_dot
                .setFillColor(&phase_dot_color(palette, phase).color());
        }
        drop(session);
        self.maybe_show_park_feedback();
    }

    /// Apply only the active pane's current values. Runs on the turn after the switch frame,
    /// never on the switch turn itself.
    fn apply_snapshot_for_pane(&self, index: usize) {
        let session = self.ivars().session.borrow();
        let reduced = self.ivars().reduced_motion.get();
        let motion = motion_presentation(session.model(), reduced);
        let display = display_selection(session.model());
        let labels: Vec<String> = display
            .options
            .iter()
            .map(|option| option.label.clone())
            .collect();
        let phase = session.model().notch_phase();
        let palette = theme::palette();
        if let Some(ui) = self.ivars().ui.borrow().as_ref() {
            match index {
                0 => {
                    if let Some(general) = ui.general.as_ref() {
                        pages::update_general(
                            general,
                            &session,
                            reduced,
                            motion,
                            &labels,
                            display.selected_index,
                        );
                    }
                }
                1 => {
                    if let Some(media) = ui.media.as_ref() {
                        pages::update_media(media, &session);
                    }
                }
                2 => {
                    if let Some(memory) = ui.memory.as_ref() {
                        pages::update_memory(
                            memory,
                            &session,
                            ui.window.frame().size.width < 900.0,
                        );
                    }
                    let presentation = memory_presentation(&session);
                    *self.ivars().last_memory_presentation.borrow_mut() = Some(presentation);
                }
                _ => {}
            }
            ui.sidebar_phase.set_text(phase_label(phase));
            ui.sidebar_phase_dot
                .setFillColor(&phase_dot_color(palette, phase).color());
        }
        drop(session);
    }

    fn appearance_restyle(&self) {
        let palette = theme::palette();
        if let Some(ui) = self.ivars().ui.borrow().as_ref() {
            ui.window.setBackgroundColor(Some(&palette.canvas.color()));
        }
        views::restyle_registered();
        self.apply_snapshot();
        if self.ivars().status.is_open() {
            self.log_geometry("appearance");
        }
    }

    /// Writes the `settings.geometry` record and its completeness verdict. Resize and
    /// appearance are coalesced to one record per change: a drag or a multi-view appearance
    /// notification would otherwise fill the bounded log with identical shapes. Every other
    /// lifecycle event records unconditionally.
    fn log_geometry(&self, reason: &'static str) {
        let started = Instant::now();
        let Some(geometry) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .and_then(geometry::snapshot)
        else {
            return;
        };
        let signature = geometry::signature(&geometry);
        let coalesced = matches!(reason, "resize" | "appearance");
        if coalesced && self.ivars().last_geometry.borrow().as_deref() == Some(signature.as_str()) {
            return;
        }
        *self.ivars().last_geometry.borrow_mut() = Some(signature);
        geometry::emit(&geometry, reason, started.elapsed().as_micros() as u64);
    }

    /// The responsive page policy for the live detail width. Called when a page is built and on
    /// every resize; `PageLayout::set_mode` itself is a no-op unless the breakpoint was crossed.
    fn page_layout_mode(&self) -> glance_core::settings_geometry::SettingsLayoutMode {
        let detail_width = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map_or((WINDOW_MIN_W - SIDEBAR_WIDTH) as f32, |ui| {
                ui.detail.frame().size.width as f32
            });
        glance_core::settings_geometry::page_layout_metrics(detail_width)
    }

    /// Keeps every built page's arrangement in step with the window width. The comparison in
    /// `PageLayout::set_mode` is cheap, so this runs on every resize and only mutates constraints
    /// when the page crosses the breakpoint.
    fn sync_page_layout_modes(&self) {
        let mode = self.page_layout_mode();
        let guard = self.ivars().ui.borrow();
        let Some(ui) = guard.as_ref() else {
            return;
        };
        let mut changed = false;
        if let Some(general) = ui.general.as_ref() {
            changed |= general.layout.set_mode(mode);
        }
        if let Some(media) = ui.media.as_ref() {
            changed |= media.layout.set_mode(mode);
        }
        if let Some(memory) = ui.memory.as_ref() {
            changed |= memory.layout.set_mode(mode);
        }
        if changed && let Some(scroll) = ui.page_scroll.as_ref() {
            scroll.layoutSubtreeIfNeeded();
        }
    }

    /// Coalesces a resize gesture into one trailing geometry record.
    fn schedule_geometry_resize(&self) {
        if let Some(controller) = self.retain_self() {
            scheduler::schedule_keyed_after(
                Duration::from_millis(100),
                self.schedule_scope(),
                KEY_GEOMETRY_RESIZE,
                move || {
                    controller.run_geometry_resize_due();
                },
            );
        }
    }

    fn publish_status(&self) {
        let session = self.ivars().session.borrow();
        let status = &self.ivars().status;
        status.set_pending(session.has_pending_telemetry_timer());
        status.set_displayed(session.displayed_current_mb());
        drop(session);
        let visible = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .is_some_and(|ui| ui.window.isVisible());
        status.set_visible(visible);
        status.set_ready(visible && self.ivars().status.is_open());
    }

    fn schedule_timer(&self) {
        let scope = self.schedule_scope();
        scheduler::cancel_key(scope, KEY_TELEMETRY);
        let next = self.ivars().session.borrow().next_deadline();
        let Some(due) = next else {
            return;
        };
        let interval = Duration::from_secs_f64((due - self.now()).max(0.001));
        if let Some(controller) = self.retain_self() {
            scheduler::schedule_keyed_after(interval, scope, KEY_TELEMETRY, move || {
                controller.run_telemetry_timer();
            });
        }
    }

    /// The synchronous "this page must be complete now" entry. It first drains a matching
    /// owned page build so a click can never attach an unfinished page, then builds the page in
    /// one turn (the initial page before show, or a click that beat the prebuild).
    fn ensure_page(&self, index: usize) -> bool {
        gate::trace_mark("pane_ensure_begin");
        {
            let guard = self.ivars().ui.borrow();
            if guard
                .as_ref()
                .is_some_and(|ui| ui.pages.get(index).is_some_and(Option::is_some))
            {
                return true;
            }
        }
        if self.finish_matching_page_build(index) {
            gate::trace_mark("pane_ensure_done");
            return true;
        }
        let Some(work) = self.construct_page_work(index) else {
            return false;
        };
        if !self.layout_page_work(&work, false) {
            self.unobserve_scroll_edge(&work.scroll);
            work.scroll.removeFromSuperview();
            return false;
        }
        if work.visible {
            self.raster_page_work(&work);
        }
        if !self.commit_page_work(work) {
            return false;
        }
        gate::trace_mark("pane_ensure_done");
        true
    }

    /// Starts the one owned post-show build. Construction is this turn's bounded work; layout
    /// and raster run in their own main-loop turns.
    fn start_page_build(&self, index: usize) -> bool {
        let generation = self.ivars().build_generation.get();
        let Some(work) = self.construct_page_work(index) else {
            return false;
        };
        let mut build = PageBuild::new(index, generation);
        let advanced = build.finished(PageBuildPhase::Construct);
        debug_assert!(
            advanced,
            "a fresh page build must accept its construct phase"
        );
        let _ = advanced;
        *self.ivars().page_build.borrow_mut() = Some(PageBuildJob {
            build,
            work: Some(work),
            layout_step: 0,
        });
        PANE_PREBUILDS.fetch_add(1, Ordering::Relaxed);
        let delay = self.page_build_hold_delay(PageBuildPhase::Construct);
        self.schedule_page_build_turn(delay);
        true
    }

    /// One turn of the owned page build. A stale generation or a closing window is dropped
    /// before it can touch a view; every completed phase schedules the next turn.
    fn advance_page_build(&self) {
        let Some(mut job) = self.ivars().page_build.borrow_mut().take() else {
            return;
        };
        let generation = self.ivars().build_generation.get();
        let closing = !self.ivars().status.is_open() || self.ivars().ui.borrow().is_none();
        match job.build.claim(generation, closing) {
            PageBuildTurn::Drop => self.discard_page_build(job, "stale-or-closing"),
            PageBuildTurn::Commit => {
                let Some(work) = job.work.take() else {
                    self.discard_page_build(job, "commit-without-work");
                    return;
                };
                if self.commit_page_work(work) {
                    gate::trace_mark("pane_ensure_done");
                    self.schedule_next_prebuild();
                }
            }
            PageBuildTurn::Work(phase) => {
                let started = gate::StageClock::start();
                let outcome = crate::objc_guard::guarded(
                    "page_build_phase",
                    Some(Err(String::from("page build phase panicked"))),
                    || Some(self.run_page_build_phase(phase, &mut job)),
                );
                match outcome {
                    Some(Ok(outcome)) => {
                        let us = started.elapsed().as_micros() as u64;
                        // `pane_raster` is recorded by `raster_page_work` itself; the other
                        // phases are recorded by their owning turn.
                        if phase == PageBuildPhase::Layout {
                            gate::note_build_stage_clock(phase.label(), us, &started);
                        }
                        diag::event(Level::Debug, "settings.build")
                            .field("stage", phase.label())
                            .field("index", job.build.pane())
                            .field("us", us)
                            .emit();
                        if outcome == PhaseOutcome::Done && !job.build.finished(phase) {
                            self.discard_page_build(job, "phase-out-of-order");
                            return;
                        }
                        let delay = self.page_build_hold_delay(phase);
                        *self.ivars().page_build.borrow_mut() = Some(job);
                        self.schedule_page_build_turn(delay);
                    }
                    _ => self.discard_page_build(job, "phase-failed"),
                }
            }
        }
    }

    /// Runs one phase on the owned work. Construct is normally done by `start_page_build`, but
    /// the synchronous attach path can ask for it too; layout and raster need the work. Media and
    /// Memory split layout across two owned turns (install, then lay out) to stay under 8 ms.
    fn run_page_build_phase(
        &self,
        phase: PageBuildPhase,
        job: &mut PageBuildJob,
    ) -> Result<PhaseOutcome, String> {
        match phase {
            PageBuildPhase::Construct => {
                if job.work.is_some() {
                    return Err(String::from("construct repeated"));
                }
                let work = self
                    .construct_page_work(job.build.pane())
                    .ok_or_else(|| String::from("construct failed"))?;
                job.work = Some(work);
                Ok(PhaseOutcome::Done)
            }
            PageBuildPhase::Layout => {
                let work = job
                    .work
                    .as_ref()
                    .ok_or_else(|| String::from("layout without a page"))?;
                let split = job.build.splits_layout();
                if split && job.layout_step == 0 {
                    if !self.layout_page_work(work, true) {
                        return Err(String::from("layout install lost its window"));
                    }
                    job.layout_step = 1;
                    return Ok(PhaseOutcome::More);
                }
                if !self.layout_page_work(work, false) {
                    return Err(String::from("layout lost its window"));
                }
                if split {
                    job.layout_step = 2;
                }
                Ok(PhaseOutcome::Done)
            }
            PageBuildPhase::Raster => {
                let work = job
                    .work
                    .as_ref()
                    .ok_or_else(|| String::from("raster without a page"))?;
                if self.raster_page_work(work) {
                    Ok(PhaseOutcome::Done)
                } else {
                    Err(String::from("raster lost its window"))
                }
            }
        }
    }

    /// Finishes every phase still owed on a build for `index`, synchronously, then commits it.
    /// A build for another pane is left in its slot and continues in its own turns.
    fn finish_matching_page_build(&self, index: usize) -> bool {
        let Some(mut job) = self.ivars().page_build.borrow_mut().take() else {
            return false;
        };
        if job.build.pane() != index {
            *self.ivars().page_build.borrow_mut() = Some(job);
            return false;
        }
        let generation = self.ivars().build_generation.get();
        let closing = !self.ivars().status.is_open() || self.ivars().ui.borrow().is_none();
        match job.build.claim(generation, closing) {
            PageBuildTurn::Drop => {
                self.discard_page_build(job, "attach-stale");
                return false;
            }
            PageBuildTurn::Commit | PageBuildTurn::Work(_) => {}
        }
        let mut turns = 0;
        while !job.build.is_done() {
            let phase = job.build.phase();
            let started = gate::StageClock::start();
            match self.run_page_build_phase(phase, &mut job) {
                Ok(PhaseOutcome::Done) => {
                    if !job.build.finished(phase) {
                        self.discard_page_build(job, "attach-phase-out-of-order");
                        return false;
                    }
                    let us = started.elapsed().as_micros() as u64;
                    if phase == PageBuildPhase::Layout {
                        gate::note_build_stage_clock(phase.label(), us, &started);
                    }
                }
                Ok(PhaseOutcome::More) => {
                    let us = started.elapsed().as_micros() as u64;
                    if phase == PageBuildPhase::Layout {
                        gate::note_build_stage_clock(phase.label(), us, &started);
                    }
                }
                Err(_) => {
                    self.discard_page_build(job, "attach-failed");
                    return false;
                }
            }
            turns += 1;
            if turns > 6 {
                self.discard_page_build(job, "attach-phase-loop");
                return false;
            }
        }
        let Some(work) = job.work.take() else {
            self.discard_page_build(job, "attach-without-work");
            return false;
        };
        if self.commit_page_work(work) {
            self.schedule_next_prebuild();
            true
        } else {
            false
        }
    }

    /// Builds the page view and prepares its scroll shell and pane rectangle off-window. No
    /// layout, hierarchy join or draw happens here; the layout turn owns installation.
    fn construct_page_work(&self, index: usize) -> Option<PageWork> {
        let mtm = MainThreadMarker::new()?;
        gate::trace_mark("pane_build_begin");
        let (view, general, media, memory) = {
            let session = self.ivars().session.borrow();
            match index {
                0 => {
                    // A/B (same Mac): the two-turn split is 2.5 + 6.9 ms but the first card
                    // layout absorbs the page-document layout (9.4 ms), total ~18.8 ms; the
                    // single build is 10.0 ms with a 0.01 ms first card. Keep the better total.
                    let draft = pages::start_general(mtm, self, &session);
                    let (view, handles) = pages::finish_general(draft, mtm, self, &session);
                    (view, Some(handles), None, None)
                }
                1 => {
                    let (view, handles) = pages::build_media(mtm, self, &session);
                    (view, None, Some(handles), None)
                }
                2 => {
                    let (view, handles) = pages::build_memory(mtm, self, &session);
                    (view, None, None, Some(handles))
                }
                _ => return None,
            }
        };
        gate::trace_mark("pane_built");
        self.wrap_page_work(mtm, index, view, general, media, memory)
    }

    fn wrap_page_work(
        &self,
        mtm: MainThreadMarker,
        index: usize,
        view: Retained<NSView>,
        general: Option<pages::GeneralPane>,
        media: Option<pages::MediaPane>,
        memory: Option<pages::MemoryPane>,
    ) -> Option<PageWork> {
        let mut guard = self.ivars().ui.borrow_mut();
        let ui = guard.as_mut()?;
        // Each pane keeps its own scroll view; switching is an isHidden toggle, not a document
        // swap plus a whole-tree layout pass. The pane's frame comes from the one pane-rect
        // rule every time it is installed, never from another view's frame.
        let scroll = views::page_scroll_shell(mtm);
        // Hidden before it joins the visible detail panel: `setDocumentView:` on a visible
        // scroll view lays the document out immediately, which would move the page layout into
        // the construct turn. The layout turn owns that pass.
        scroll.setHidden(true);
        scroll.setTranslatesAutoresizingMaskIntoConstraints(true);
        gate::trace_mark("pane_shell_ready");
        // Prepare the document and the pane rectangle off-window. Joining the hierarchy is the
        // layout turn's first step: adding a prepared scroll costs 1-2 ms, and keeping it out of
        // the construct turn is what holds Memory's construct under the 8 ms budget.
        scroll.setDocumentView(Some(&view));
        gate::trace_mark("pane_document_set");
        let width = view
            .widthAnchor()
            .constraintEqualToAnchor(&scroll.contentView().widthAnchor());
        width.setActive(true);
        gate::trace_mark("pane_constraint_set");
        apply_pane_frame(&scroll, ui);
        gate::trace_mark("pane_frame_set");
        // A pane built after show goes below the visible pane: its layout/raster turns are
        // visible passes, and the visible pane covers the same rect.
        let visible = ui.window.isVisible()
            && ui.pane != usize::MAX
            && ui.pane != index
            && ui.page_scroll.is_some();
        gate::trace_mark("pane_scroll_ready");
        Some(PageWork {
            index,
            view,
            scroll,
            general,
            media,
            memory,
            visible,
            laid_out_width: Cell::new(0.0),
        })
    }

    /// Installs and/or lays the page out at the pane width. `install_only` is the first half of
    /// a split layout phase (Media and Memory): add the prepared scroll and set the one pane
    /// rect, leaving the page layout for the next turn. A post-show page is unhidden below the
    /// active page for the layout pass so AppKit tiles it, then hidden again; the initial page is
    /// laid out while the window is still off-screen.
    fn layout_page_work(&self, work: &PageWork, install_only: bool) -> bool {
        {
            let guard = self.ivars().ui.borrow();
            let Some(ui) = guard.as_ref() else {
                return false;
            };
            // SAFETY: the scroll and its superview are live AppKit views on this main thread.
            let attached = unsafe { work.scroll.superview().is_some() };
            if !attached {
                if work.visible {
                    ui.detail.addSubview_positioned_relativeTo(
                        &work.scroll,
                        objc2_app_kit::NSWindowOrderingMode::Below,
                        ui.page_scroll.as_deref().map(|scroll| &**scroll),
                    );
                } else {
                    ui.detail.addSubview(&work.scroll);
                }
                gate::trace_mark("pane_added");
            }
            // Re-apply the one pane rect in case a resize happened between the phases.
            apply_pane_frame(&work.scroll, ui);
            sync_page_frames(ui);
        }
        if install_only {
            gate::trace_mark("pane_layout_installed");
            return true;
        }
        views::observe_scroll_edge(self, &work.scroll);
        gate::trace_mark("pane_layout_begin");
        // A hidden scroll view does not tile. The page is unhidden for this one pass — below
        // the active page after show, or while the window is still off-screen before show —
        // then hidden again. The initial page keeps the same pass the single-turn build used.
        work.scroll.setHidden(false);
        work.scroll.layoutSubtreeIfNeeded();
        work.view.layoutSubtreeIfNeeded();
        work.scroll.layoutSubtreeIfNeeded();
        work.laid_out_width
            .set(work.scroll.contentView().frame().size.width);
        work.scroll.setHidden(true);
        gate::trace_mark("pane_layout_done");
        true
    }

    /// Rasterises the page's visible rows once into an offscreen bitmap. Without this the first
    /// unhide rasterises every glyph of the page inside the switch's CA commit (measured
    /// 11-18 ms, REG-T146-1). Bounded by the pane's visible rect; owns no state.
    fn raster_page_work(&self, work: &PageWork) -> bool {
        if !work.visible {
            return true;
        }
        {
            let guard = self.ivars().ui.borrow();
            let Some(ui) = guard.as_ref() else {
                return false;
            };
            apply_pane_frame(&work.scroll, ui);
            sync_page_frames(ui);
        }
        let started = gate::StageClock::start();
        work.scroll.setHidden(false);
        // A resize between the layout and raster turns changes the document width; lay out
        // again only then, so the cached pixels match the live page without taxing every raster.
        let clip_width = work.scroll.contentView().frame().size.width;
        if (clip_width - work.laid_out_width.get()).abs() > 0.5 {
            work.scroll.layoutSubtreeIfNeeded();
            work.view.layoutSubtreeIfNeeded();
            work.scroll.layoutSubtreeIfNeeded();
            work.laid_out_width.set(clip_width);
        }
        let visible = work.view.visibleRect();
        if visible.size.width > 0.0
            && visible.size.height > 0.0
            && let Some(bitmap) = work.view.bitmapImageRepForCachingDisplayInRect(visible)
        {
            work.view
                .cacheDisplayInRect_toBitmapImageRep(visible, &bitmap);
        }
        work.scroll.setHidden(true);
        gate::note_build_stage_clock(
            "pane_raster",
            started.elapsed().as_micros() as u64,
            &started,
        );
        true
    }

    /// Commits a finished page into the window. The build slot is already empty by the time
    /// this runs, so no stale turn can observe a half-committed page.
    fn commit_page_work(&self, work: PageWork) -> bool {
        let PageWork {
            index,
            view,
            scroll,
            general,
            media,
            memory,
            ..
        } = work;
        let mut guard = self.ivars().ui.borrow_mut();
        let Some(ui) = guard.as_mut() else {
            self.unobserve_scroll_edge(&scroll);
            scroll.removeFromSuperview();
            return false;
        };
        scroll.setHidden(true);
        ui.scrolls[index] = Some(scroll);
        ui.pages[index] = Some(view);
        if let Some(general) = general {
            ui.focus_chains[0] = general.focus_chain.clone();
            ui.general = Some(general);
        }
        if let Some(media) = media {
            ui.focus_chains[1] = media.focus_chain.clone();
            ui.media = Some(media);
        }
        if let Some(memory) = memory {
            ui.focus_chains[2] = memory.focus_chain.clone();
            ui.memory = Some(memory);
        }
        // A resize may have crossed the breakpoint while this page was in its build turns; the
        // committed page adopts the live mode before its first visible pass.
        let mode = glance_core::settings_geometry::page_layout_metrics(
            ui.detail.frame().size.width as f32,
        );
        let mut remode = false;
        if let Some(general) = ui.general.as_ref() {
            remode |= general.layout.set_mode(mode);
        }
        if let Some(media) = ui.media.as_ref() {
            remode |= media.layout.set_mode(mode);
        }
        if let Some(memory) = ui.memory.as_ref() {
            remode |= memory.layout.set_mode(mode);
        }
        if remode && let Some(page) = ui.pages[index].clone() {
            page.layoutSubtreeIfNeeded();
        }
        gate::trace_mark("pane_hidden");
        drop(guard);
        if index == 2 {
            let started = Instant::now();
            self.prewarm_memory_values();
            gate::note_build_stage("memory_prewarm", started.elapsed().as_micros() as u64);
        }
        true
    }

    /// Drops a half-built page: remove its scroll (and any notification registration) so a
    /// stale turn leaves nothing behind.
    fn discard_page_build(&self, mut job: PageBuildJob, reason: &'static str) {
        if let Some(work) = job.work.take() {
            self.unobserve_scroll_edge(&work.scroll);
            work.scroll.setHidden(true);
            work.scroll.removeFromSuperview();
        }
        diag::event(Level::Debug, "settings.build")
            .field("stage", "page_dropped")
            .field("reason", reason)
            .field("index", job.build.pane())
            .emit();
    }

    fn unobserve_scroll_edge(&self, scroll: &NSScrollView) {
        let clip = scroll.contentView();
        // SAFETY: the observer is this live controller and the object is the clip the matching
        // `observe_scroll_edge` registered.
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver_name_object(
                &*(self as *const Self).cast(),
                None,
                Some(&clip),
            );
        }
    }

    fn schedule_page_build_turn(&self, delay: f64) {
        if let Some(controller) = self.retain_self() {
            scheduler::schedule_keyed_after(
                Duration::from_secs_f64(delay.max(0.0)),
                self.schedule_scope(),
                KEY_PAGE_BUILD_TURN,
                move || {
                    controller.advance_page_build();
                },
            );
        }
    }

    fn schedule_next_prebuild(&self) {
        if !self.ivars().status.is_open() {
            return;
        }
        if std::env::var_os("GLANCE_NO_PANE_PREBUILD").is_some() {
            return;
        }
        if let Some(controller) = self.retain_self() {
            scheduler::schedule_keyed_after(
                Duration::from_millis(20),
                self.schedule_scope(),
                KEY_PREBUILD_NEXT_PANE,
                move || {
                    controller.run_prebuild_next_pane();
                },
            );
        }
    }

    #[cfg(feature = "harness")]
    fn page_build_hold_delay(&self, phase: PageBuildPhase) -> f64 {
        if harness::page_build_hold() == Some(phase) {
            // Harness-only: hold the next turn long enough for the scenario to select, close or
            // resize while this phase is unfinished.
            0.4
        } else {
            0.0
        }
    }

    #[cfg(not(feature = "harness"))]
    fn page_build_hold_delay(&self, _phase: PageBuildPhase) -> f64 {
        0.0
    }

    fn attach_page(&self, index: usize) {
        gate::trace_mark("attach_begin");
        if !self.ensure_page(index) {
            return;
        }
        gate::trace_mark("attach_ensured");
        {
            let mut guard = self.ivars().ui.borrow_mut();
            let Some(ui) = guard.as_mut() else {
                return;
            };
            if ui.pane == index {
                return;
            }
            if let Some(scroll) = ui.scrolls[index].clone() {
                // All panes share the same pane rect; the one layout owner sets it again here
                // so a window resize or a titlebar change is picked up before the swap.
                sync_page_frames(ui);
                // All panes were added to `detail` when they were built; only one is visible, so
                // z-order among them does not matter. Re-inserting the subtree here cost ~2 ms
                // per switch and forced layout; just toggle visibility.
                for (slot_index, slot) in ui.scrolls.iter().enumerate() {
                    if let Some(other) = slot
                        && slot_index != index
                    {
                        other.setHidden(true);
                    }
                }
                gate::trace_mark("attach_unhide_begin");
                scroll.setHidden(false);
                // A pane laid out in its build turn already has its document at the pane
                // width. If that layout raced with the window's first pass, do it now; this is
                // the same one layout owner, not a second geometry copy.
                let clip_width = scroll.contentView().frame().size.width;
                let document_width = ui.pages[index]
                    .as_ref()
                    .map_or(0.0, |page| page.frame().size.width);
                if ui.window.isVisible() && (clip_width - document_width).abs() > 0.5 {
                    scroll.layoutSubtreeIfNeeded();
                    if let Some(page) = ui.pages[index].clone() {
                        page.layoutSubtreeIfNeeded();
                    }
                    scroll.layoutSubtreeIfNeeded();
                }
                gate::trace_mark("attach_unhide_done");
                ui.page_scroll = Some(scroll);
            }
            ui.pane = index;
        }
        gate::trace_mark("attach_done");
        self.update_scroll_edge();
        if real_input() {
            write_real_input_targets();
        }
    }

    /// Applies a cheap light sample when the hidden Memory pane is built so the first switch
    /// shows current values and does not invalidate the pane.
    fn prewarm_memory_values(&self) {
        let light = self
            .ivars()
            .telemetry_samplers
            .borrow()
            .as_ref()
            .map(|(_, light)| light.clone());
        let Some(light) = light else {
            return;
        };
        let usage = light();
        let mut session = self.ivars().session.borrow_mut();
        session.apply_light_sample(usage);
        let presentation = memory_presentation(&session);
        *self.ivars().last_memory_presentation.borrow_mut() = Some(presentation);
        let narrow = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .is_some_and(|ui| ui.window.frame().size.width < 900.0);
        if let Some(ui) = self.ivars().ui.borrow().as_ref()
            && let Some(memory) = ui.memory.as_ref()
        {
            pages::update_memory(memory, &session, narrow);
        }
        drop(session);
        self.ivars().last_memory_prewarm.set(Some(Instant::now()));
    }

    fn schedule_memory_refresh(&self) {
        if let Some(controller) = self.retain_self() {
            scheduler::schedule_keyed_after(
                Duration::from_millis(200),
                self.schedule_scope(),
                KEY_MEMORY_REFRESH,
                move || {
                    controller.run_memory_refresh();
                },
            );
        }
    }

    fn show_pane(&self, index: usize) {
        gate::trace_mark("switch_begin");
        let started = Instant::now();
        let Some(tab) = tab_from_index(index) else {
            return;
        };
        let now = self.now();
        let presampled = tab == SettingsTab::MemoryAndPerformance
            && self
                .ivars()
                .last_memory_prewarm
                .get()
                .is_some_and(|at| at.elapsed() < Duration::from_secs(10));
        if presampled {
            self.ivars()
                .session
                .borrow_mut()
                .select_tab_presampled(tab, now);
        } else {
            self.ivars().session.borrow_mut().select_tab(tab, now);
        }
        if tab != SettingsTab::MemoryAndPerformance {
            self.stop_telemetry_queue();
        }
        if self.window_is_active() {
            self.ivars().session.borrow_mut().enable_auto_refresh(now);
        }
        gate::trace_mark("switch_prepared");
        self.attach_page(index);
        gate::trace_mark("switch_attached");
        gate::trace_mark("switch_row");
        // The selection may come from a programmatic pane switch; keep the row, hover pill and
        // nav-cell state in step with the visible page (the deferred apply used to do this).
        self.select_row(index);
        self.install_focus_chain(index);
        gate::trace_mark("switch_focus");
        // The pane was laid out when it was built and its values are kept current by
        // `apply_snapshot`; the switch itself is the visibility toggle in `attach_page`.
        if index == 1
            && let Some(recheck) = self.ivars().on_recheck_calendar.borrow().as_ref()
        {
            recheck();
        }
        self.apply_snapshot_for_pane(index);
        self.log_geometry("switch");
        gate::trace_mark("switch_snapshot");
        self.publish_status();
        self.schedule_timer();
        gate::trace_mark("switch_end");
        gate::note_handler(started.elapsed().as_micros() as u64);
    }

    fn select_row(&self, index: usize) {
        let Some(table) = self.ivars().ui.borrow().as_ref().map(|ui| ui.table.clone()) else {
            return;
        };
        self.ivars().suppress_selection.set(true);
        table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(index), false);
        self.ivars().suppress_selection.set(false);
        self.clear_sidebar_hover();
        self.invalidate_sidebar_rows();
        self.update_nav_cells();
    }

    /// The row view owns the selection pill; with `selectionHighlightStyle = None` AppKit does
    /// not repaint the deselected row for us. Invalidate every realized row so the old row's
    /// accent din  disappears in the same display pass as the new row's accent pill.
    fn invalidate_sidebar_rows(&self) {
        let Some(table) = self
            .ivars()
            .ui
            .try_borrow()
            .ok()
            .and_then(|ui| ui.as_ref().map(|ui| ui.table.clone()))
        else {
            return;
        };
        for row in 0..table.numberOfRows() {
            if let Some(row_view) = table.rowViewAtRow_makeIfNecessary(row, false) {
                row_view.setNeedsDisplayInRect(row_view.bounds());
            }
        }
    }

    fn update_nav_cells(&self) {
        let Some(table) = self.ivars().ui.borrow().as_ref().map(|ui| ui.table.clone()) else {
            return;
        };
        let selected = table.selectedRow();
        for row in 0..table.numberOfRows() {
            if let Some(cell) = table.viewAtColumn_row_makeIfNecessary(0, row, false) {
                // SAFETY: `setSelected:` is GlanceSettingsNavCell's own `@objc` method.
                let _: () = unsafe { msg_send![&*cell, setSelected: row == selected] };
            }
        }
    }

    /// Clears every hover pill. Selection is the only state that may paint after a pane
    /// switch: a tracking-area exit can be missed when the window changes key or a row is
    /// rebuilt, which used to leave the previous row looking selected next to the real one.
    fn clear_sidebar_hover(&self) {
        let Some(table) = self
            .ivars()
            .ui
            .try_borrow()
            .ok()
            .and_then(|ui| ui.as_ref().map(|ui| ui.table.clone()))
        else {
            return;
        };
        for row in 0..table.numberOfRows() {
            if let Some(row_view) = table.rowViewAtRow_makeIfNecessary(row, false) {
                // SAFETY: Row views are GlanceSettingsSidebarRow, whose `setHovered:` is defined.
                let _: () = unsafe { msg_send![&*row_view, setHovered: false] };
            }
        }
    }

    fn install_focus_chain(&self, index: usize) {
        let guard = self.ivars().ui.borrow();
        let Some(ui) = guard.as_ref() else {
            return;
        };
        let table = ui.table.clone();
        let chain = ui.focus_chains.get(index).cloned().unwrap_or_default();
        if let Some(first) = chain.first() {
            // SAFETY: All views are live subviews of this window.
            unsafe { table.setNextKeyView(Some(first)) };
        }
        for pair in chain.windows(2) {
            // SAFETY: All views are live subviews of this window.
            unsafe { pair[0].setNextKeyView(Some(&pair[1])) };
        }
        if let Some(last) = chain.last() {
            // SAFETY: All views are live subviews of this window.
            unsafe { last.setNextKeyView(Some(&table)) };
        }
        let _ = &ui;
    }

    fn update_scroll_edge(&self) {
        // A bounds notification can arrive while another Settings operation owns the UI borrow.
        // Missing one edge update is harmless; panicking across AppKit is not.
        let Ok(guard) = self.ivars().ui.try_borrow() else {
            return;
        };
        let Some(ui) = guard.as_ref() else {
            return;
        };
        let Some(scroll) = ui.page_scroll.as_ref() else {
            return;
        };
        let clip = scroll.contentView();
        let scrolled = clip.bounds().origin.y > 0.5;
        ui.bar_separator.setHidden(!scrolled);
    }

    fn flash_scroller(&self) {
        let Ok(guard) = self.ivars().ui.try_borrow() else {
            return;
        };
        let Some(scroll) = guard.as_ref().and_then(|ui| ui.page_scroll.clone()) else {
            return;
        };
        // SAFETY: The shared page scroll view is live; `flashScrollers` is its own method.
        let _: () = unsafe { msg_send![&*scroll, flashScrollers] };
    }

    fn window_became_key(&self) {
        gate::trace_mark("wbk_enter");
        if let Some(recheck) = self.ivars().on_recheck_calendar.borrow().as_ref() {
            gate::trace_mark("wbk_recheck_begin");
            recheck();
            gate::trace_mark("wbk_recheck_end");
        }
        gate::trace_mark("wbk_flash_begin");
        self.flash_scroller();
        gate::trace_mark("wbk_flash_end");
        gate::trace_mark("wbk_edge_begin");
        self.update_scroll_edge();
        gate::trace_mark("wbk_edge_end");
        if !self.window_is_active() {
            gate::trace_mark("wbk_inactive");
            gate::trace_mark("wbk_exit");
            return;
        }
        gate::trace_mark("wbk_active");
        let tab = self.ivars().session.borrow().model().active_tab();
        let now = self.now();
        self.ivars().session.borrow_mut().enable_auto_refresh(now);
        gate::trace_mark("wbk_refresh_begin");
        if tab == SettingsTab::MemoryAndPerformance && !self.ivars().session.borrow().is_measuring()
        {
            // Never sample (or seed the alloc-gate baseline from the malloc zones) on
            // this main-thread turn: the rapid deadline runs the full sample on the
            // telemetry worker, and its response applies and coalesces the redraw.
            self.ivars().session.borrow_mut().schedule_rapid_sample(now);
            self.schedule_timer();
        }
        gate::trace_mark("wbk_refresh_end");
        gate::trace_mark("wbk_exit");
    }

    fn show(&self, focused: bool) {
        gate::trace_mark("show_begin");
        let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        else {
            return;
        };
        let qa = std::env::var_os("GLANCE_SETTINGS_QA_DIR").is_some();
        // The focus mode belongs to this open; click handling reads it later.
        self.ivars().open_mode.set(open_mode_from_focused(focused));
        // A fresh click gate for this open: not key, AppKit may not key it from a click until
        // the product's handover boundary (#155).
        let key_generation = self.ivars().key_generation.get().wrapping_add(1);
        self.ivars().key_generation.set(key_generation);
        window.configure_key_gate(key_generation, focused);
        // Harness/gate/live paths place Settings at the screen's bottom-left (inside the
        // visible frame, so the Dock and menu bar are respected) before ordering it front.
        if harness_bottom_left() {
            place_bottom_left(&window);
        }
        gate::trace_mark("show_place");
        if let Some(shadow_level) = crate::shadow_host::active_shadow_level() {
            crate::shadow_host::configure_shadow_window(&window, shadow_level);
        }
        // First layout of the chrome/table must happen before the window is ordered front; it is
        // the remaining open-path block (~50-100 ms on the first build) and is tracked as the
        // target-3 open residual.
        if let Some(content) = window.contentView() {
            gate::trace_mark("show_layout_begin");
            content.layoutSubtreeIfNeeded();
            gate::trace_mark("show_layout_done");
        }
        // The pane frames follow the window's current layout; derive them again after the
        // show-time layout. The designed size was pinned before the initial pane was built,
        // and a reopen keeps the size the user chose.
        if let Some(ui) = self.ivars().ui.borrow().as_ref() {
            sync_page_frames(ui);
        }
        self.ivars().activation_done.set(false);
        if focused {
            if crate::shadow_host::active_shadow_level().is_some() {
                window.orderFrontRegardless();
            } else {
                match activation_mode() {
                    ActivationMode::NonactivatingPanel => {
                        // A non-activating panel may become key without activating the app. On a
                        // user open we only allow that when Glance is already active; the deferred
                        // `makeKeyDeferred:` turn re-checks the one focus rule, and when another app
                        // is frontmost the panel is ordered front and stays non-key until a click.
                        window.orderFrontRegardless();
                        gate::trace_mark("show_ordered");
                    }
                    ActivationMode::AfterMenu => {
                        // The status menu owns the event loop while it tracks; activating inside it
                        // is best-effort and often declined. Activate when the menu ends, with a
                        // short fallback for gear/⌘, opens that have no menu.
                        let center = NSNotificationCenter::defaultCenter();
                        // SAFETY: the observer is this live controller and the selector is its own.
                        // SAFETY: the observer is this live controller and the selector is its own.
                        unsafe {
                            let observer: &AnyObject = &*(self as *const Self).cast();
                            center.addObserver_selector_name_object(
                                observer,
                                sel!(menuTrackingEnded:),
                                Some(objc2_app_kit::NSMenuDidEndTrackingNotification),
                                None,
                            );
                        }
                        if let Some(controller) = self.retain_self() {
                            scheduler::schedule_keyed_after(
                                Duration::from_millis(300),
                                self.schedule_scope(),
                                KEY_ACTIVATE_AFTER_MENU,
                                move || {
                                    controller.activate_after_menu();
                                },
                            );
                        }
                        window.orderFrontRegardless();
                    }
                    ActivationMode::Immediate => {
                        let _ = focus::activate_settings_app();
                        window.orderFrontRegardless();
                    }
                }
                if qa {
                    // QA-only: the capture harness explicitly activates this process and needs a
                    // keyed window. This is never the shipped path, so it may skip the focus rule.
                    window.allow_key_request();
                    window.makeKeyWindow();
                    qa_activate_app();
                }
            }
        } else {
            window.orderFrontRegardless();
        }
        gate::trace_mark("show_ordered");
        window.displayIfNeeded();
        gate::trace_mark("show_displayed");
        if focused && !qa && crate::shadow_host::active_shadow_level().is_none() {
            // Making the panel key is a WindowServer round-trip (~5 ms measured). Order it
            // front and display first, then key it on the next run-loop turn so the visible
            // frame is not blocked by that round-trip. `make_key_deferred` asks the one focus
            // rule and keeps the keyboard with the user's app when Glance is inactive.
            if let Some(controller) = self.retain_self() {
                scheduler::schedule_keyed_next_turn(
                    self.schedule_scope(),
                    KEY_MAKE_KEY_DEFERRED,
                    move || {
                        controller.make_key_deferred(sel!(makeKeyDeferred:), None);
                    },
                );
            }
        }
        let mtm = MainThreadMarker::new();
        let active = mtm.is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive());
        let keys = settings_may_take_keys(
            open_mode_from_focused(focused),
            SettingsKeyTrigger::Open,
            active,
        );
        diag::event(Level::Info, "settings.show")
            .field("active", active)
            .field("key", window.isKeyWindow())
            .field("panel", window.isVisible())
            .field("keys", keys)
            .emit();
        gate::note_shown(&window);
        if real_input() {
            write_real_input_targets();
        }
        diag::event(Level::Info, "settings.state")
            .field("hash", qa_state_fingerprint())
            .field("level", window.level())
            .emit();
        // Build the panes the user did not open on, on the next run-loop turns. They are hidden
        // but retained and laid out, so the first tab switch is an isHidden toggle rather than
        // a 12-23 ms construction on the click. This happens after the first frame, before a
        // hand can reach the sidebar.
        if std::env::var_os("GLANCE_NO_PANE_PREBUILD").is_none()
            && let Some(controller) = self.retain_self()
        {
            scheduler::schedule_keyed_after(
                Duration::from_millis(30),
                self.schedule_scope(),
                KEY_PREBUILD_NEXT_PANE,
                move || {
                    controller.run_prebuild_next_pane();
                },
            );
        }
        if focused {
            let now = self.now();
            self.ivars().session.borrow_mut().enable_auto_refresh(now);
        }
        self.ivars().status.set_open(true);
        self.ivars().status.set_ready(true);
        self.ivars().status.set_visible(true);
        self.ivars()
            .status
            .set_window_number(Some(window.windowNumber() as i64));
        self.flash_scroller();
        self.update_scroll_edge();
        self.publish_status();
        self.schedule_timer();
        self.log_geometry("open");
        gate::trace_mark("show_end");
    }

    fn reopen(&self, request: SettingsRequest, surface: SurfaceState, focused: bool) {
        self.invalidate_scheduled_work("window-reopened");
        {
            let mut session = self.ivars().session.borrow_mut();
            session.model_mut().sync_from_notch_with_surface(
                request.config,
                request.displays,
                request.calendar_auth,
                request.phase,
                surface,
            );
            session.model_mut().sync_media_helper(request.media_helper);
            let now = self.now();
            // Deferred like the first open: reopening onto Memory must not run a full
            // sample (procwatch + malloc-zone seeding) on the main thread.
            session.open_on_tab_deferred(request.tab, now);
        }
        self.attach_page(tab_index(request.tab));
        self.select_row(tab_index(request.tab));
        self.install_focus_chain(tab_index(request.tab));
        self.apply_snapshot();
        self.show(focused);
    }

    fn sync(&self, state: SettingsSync, surface: SurfaceState) {
        let mut session = self.ivars().session.borrow_mut();
        session.model_mut().sync_from_notch_with_surface(
            state.config,
            state.displays,
            state.calendar_auth,
            state.phase,
            surface,
        );
        session.model_mut().sync_media_helper(state.media_helper);
        drop(session);
        self.apply_snapshot();
        self.publish_status();
    }

    fn close(&self) {
        self.ivars().status.set_pending_open(false);
        let window = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone());
        match window {
            Some(window) if window.isVisible() => window.performClose(None),
            // AppKit posts `windowWillClose:` only for a window it actually closes. A close
            // requested while the staged build has not ordered the panel front (or before the
            // first window exists) would otherwise never run the close callback, leaving the
            // machine's Settings suspension latched and hover dead until a later open/close.
            // Tear down directly; this is the same path `windowWillClose:` takes.
            _ => self.teardown_and_close(),
        }
    }

    fn teardown_and_close(&self) {
        self.log_geometry("close");
        self.ivars().status.set_pending_open(false);
        *self.ivars().build.borrow_mut() = None;
        // Invalidate every scheduled callback and in-flight page build before the window's
        // views go away. Pending closures are dropped immediately so no stale turn can run
        // and no scheduled closure retains this controller past close.
        self.invalidate_scheduled_work("window-closed");
        // Keep the controller alive through AppKit's close notification and the callback.
        // SAFETY: `self` is a live Objective-C object for the duration of this method.
        let keep_alive = unsafe { Retained::retain(self as *const Self as *mut Self) };
        let Some(keep_alive) = keep_alive else {
            return;
        };
        if let Some(timer) = self.ivars().stress_timer.borrow_mut().take() {
            views::timer_invalidate(&timer);
        }
        // Join the telemetry worker and drop the samplers it owned. Both own closures over the
        // app's state; a closed window must not keep a sampler or a worker alive.
        self.stop_telemetry_queue();
        self.ivars().telemetry_samplers.borrow_mut().take();
        *self.ivars().last_memory_presentation.borrow_mut() = None;
        views::remove_observers(self);
        self.ivars().observer_count.set(0);
        self.ivars().session.borrow_mut().handle_close();
        self.ivars().status.set_open(false);
        self.ivars().status.set_ready(false);
        self.ivars().status.set_visible(false);
        self.ivars().status.set_pending(false);
        self.ivars().status.set_displayed(None);
        diag::event(Level::Info, "settings.window_closed")
            .field("id", self.ivars().id)
            .emit();

        let window = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone());
        if let Some(window) = window {
            window.cancel_key_handover();
            window.remove_workspace_observer();
            let frame = window.frame();
            LAST_POSITION.with(|position| {
                *position.borrow_mut() = Some((frame.origin.x, frame.origin.y));
            });
            window.orderOut(None);
            window.setContentViewController(None);
            window.setDelegate(None);
        }
        *self.ivars().ui.borrow_mut() = None;
        views::clear_theme_registry();
        if let Some(on_close) = self.ivars().on_close.borrow_mut().take() {
            on_close();
        }
        let _ = self.ivars().on_recheck_calendar.borrow_mut().take();

        let id = self.ivars().id;
        // The controller itself is retained by CURRENT_CONTROLLER while the telemetry worker
        // may still post a response. Once the window is closed, clear both: the controller,
        // its session and its samplers hold the last open's state and must not outlive it.
        let controller_ptr = std::ptr::from_ref(self) as usize;
        schedule_main(move || {
            WINDOW.with(|slot| {
                let matches = slot.borrow().as_ref().is_some_and(|open| open.id == id);
                if matches {
                    slot.borrow_mut().take();
                }
            });
            CURRENT_CONTROLLER.with(|slot| {
                let matches = slot.borrow().as_ref().is_some_and(|controller| {
                    Retained::as_ptr(controller) as usize == controller_ptr
                });
                if matches {
                    slot.borrow_mut().take();
                }
            });
        });
        drop(keep_alive);
    }

    fn refresh_session(&self) {
        let sampled = self.ivars().session.borrow_mut().refresh_telemetry();
        if sampled {
            self.apply_snapshot();
            self.publish_status();
            if let Some(ui) = self.ivars().ui.borrow().as_ref()
                && let Some(memory) = ui.memory.as_ref()
            {
                memory.updated.set_text("Sampled just now");
            }
        }
    }

    /// Forces the window's pane for the offscreen/debug QA harness.
    fn qa_select_pane(&self, index: usize) {
        if self.ivars().session.borrow().model().active_tab()
            == tab_from_index(index).unwrap_or(SettingsTab::General)
        {
            return;
        }
        self.show_pane(index);
    }

    fn qa_resize(&self, width: f64, height: f64) {
        let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        else {
            return;
        };
        let frame = window.frame();
        window.setFrame_display(NSRect::new(frame.origin, NSSize::new(width, height)), true);
    }

    fn qa_frame(&self) -> Option<(f64, f64, f64, f64, f64, f64)> {
        let window = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())?;
        let frame = window.frame();
        let min = window.minSize();
        let max = window.maxSize();
        let content_min = window.contentMinSize();
        let content_max = window.contentMaxSize();
        Some((
            frame.size.width,
            frame.size.height,
            min.width,
            max.width,
            content_min.width,
            content_max.width,
        ))
    }

    fn qa_capture_screen(&self, path: &str) -> bool {
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        else {
            return false;
        };
        let frame = window.frame();
        let Some(screen) = window.screen() else {
            return false;
        };
        let screen_height = screen.frame().size.height;
        let rect = CGRect::new(
            CGPoint::new(
                frame.origin.x,
                screen_height - frame.origin.y - frame.size.height,
            ),
            CGSize::new(frame.size.width, frame.size.height),
        );
        views::capture_screen_rect_png(rect, path)
    }

    fn qa_capture(&self, path: &str) -> bool {
        let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        else {
            return false;
        };
        views::capture_window_png(&window, path)
    }

    /// Capture our own window through the window server by window id, with no
    /// displayIfNeeded/cacheDisplay. Works below the wallpaper and cannot see another app.
    fn qa_capture_own(&self, path: &str) -> bool {
        let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        else {
            return false;
        };
        u32::try_from(window.windowNumber())
            .ok()
            .is_some_and(|id| views::capture_window_id_png(id, path))
    }

    fn finish_menu_capture(&self) {
        let menu = self.ivars().qa_menu.borrow_mut().take();
        let path = self.ivars().qa_menu_path.borrow_mut().take();
        let (Some(menu), Some(path)) = (menu, path) else {
            return;
        };
        let menu_window =
            views::top_owned_window_id(i32::try_from(std::process::id()).unwrap_or(0));
        let settings_window = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .and_then(|ui| u32::try_from(ui.window.windowNumber()).ok());
        let context = {
            use objc2_core_foundation::{CGPoint, CGRect, CGSize};
            let guard = self.ivars().ui.borrow();
            guard.as_ref().map(|ui| {
                let frame = ui.window.frame();
                let screen_height = ui
                    .window
                    .screen()
                    .map(|screen| screen.frame().size.height)
                    .unwrap_or(0.0);
                let margin = 16.0;
                let rect = CGRect::new(
                    CGPoint::new(
                        frame.origin.x - margin,
                        screen_height - (frame.origin.y + frame.size.height) - margin,
                    ),
                    CGSize::new(
                        frame.size.width + margin * 2.0,
                        frame.size.height + margin * 2.0,
                    ),
                );
                views::capture_screen_rect_png(rect, &path)
            })
        };
        let captured = context.unwrap_or(false)
            || match (settings_window, menu_window) {
                (Some(settings), Some(menu)) => {
                    views::capture_windows_png(&[settings, menu], &path)
                        || views::capture_window_id_png(menu, &path)
                }
                (_, Some(menu)) => views::capture_window_id_png(menu, &path),
                _ => false,
            };
        eprintln!("QA_MENU settings={settings_window:?} menu={menu_window:?} captured={captured}");
        menu.cancelTracking();
    }

    fn qa_open_display_menu_and_capture(&self, path: &str) -> bool {
        if !self.ensure_page(0) {
            return false;
        }
        let popup = {
            let guard = self.ivars().ui.borrow();
            let Some(general) = guard.as_ref().and_then(|ui| ui.general.as_ref()) else {
                return false;
            };
            general.display_popup.clone()
        };
        let Some(menu) = popup.menu() else {
            return false;
        };
        *self.ivars().qa_menu.borrow_mut() = Some(menu.clone());
        *self.ivars().qa_menu_path.borrow_mut() = Some(path.to_string());
        if let Some(controller) = self.retain_self() {
            // The main-thread scheduler arms its NSTimer in `NSRunLoopCommonModes`, so this
            // fires during menu tracking mode and cancels tracking after capture.
            scheduler::schedule_keyed_after(
                Duration::from_millis(800),
                self.schedule_scope(),
                KEY_QA_MENU_CAPTURE,
                move || {
                    controller.finish_menu_capture();
                },
            );
        }
        let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::ZERO, Some(&popup));
        true
    }

    fn qa_redraw(&self) {
        let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        else {
            return;
        };
        if let Some(view) = window.contentView() {
            view.setNeedsDisplayInRect(view.bounds());
        }
        window.displayIfNeeded();
    }

    fn qa_scroll(&self, bottom: bool) {
        let Some(scroll) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .and_then(|ui| ui.page_scroll.clone())
        else {
            return;
        };
        let clip = scroll.contentView();
        let Some(document) = scroll.documentView() else {
            return;
        };
        let max = (document.bounds().size.height - clip.bounds().size.height).max(0.0);
        let y = if bottom { max } else { 0.0 };
        if (clip.bounds().origin.y - y).abs() < 0.5 {
            self.update_scroll_edge();
            return;
        }
        clip.scrollToPoint(NSPoint::new(0.0, y));
        // SAFETY: The shared scroll view is live; `reflectScrolledClipView:` is its own method.
        let _: () = unsafe { msg_send![&*scroll, reflectScrolledClipView: &*clip] };
        self.update_scroll_edge();
    }

    fn qa_focus(&self, kind: &str) -> bool {
        let guard = self.ivars().ui.borrow();
        let Some(ui) = guard.as_ref() else {
            return false;
        };
        let target = match kind {
            "switch" => ui.general.as_ref().map(|general| {
                Retained::into_super(Retained::into_super(Retained::into_super(
                    general.auto_switch.clone(),
                )))
            }),
            "preview" => ui
                .general
                .as_ref()
                .map(|general| Retained::into_super(Retained::into_super(general.preview.clone()))),
            "primary" => ui.memory.as_ref().map(|memory| {
                Retained::into_super(Retained::into_super(memory.park_button.clone()))
            }),
            _ => None,
        };
        let Some(target) = target else {
            return false;
        };
        let window = ui.window.clone();
        drop(guard);
        let accepted = window.makeFirstResponder(Some(&target));
        let responder = window.firstResponder();
        let target_ptr = Retained::as_ptr(&target) as *const ();
        let is_target = responder
            .as_ref()
            .is_some_and(|responder| Retained::as_ptr(responder) as *const () == target_ptr);
        target.setNeedsDisplayInRect(target.bounds());
        window.displayIfNeeded();
        accepted && is_target
    }
}

fn phase_dot_color(palette: theme::Palette, phase: NotchPhase) -> theme::Rgb {
    match phase {
        NotchPhase::DeepDormant => palette.sage,
        NotchPhase::WarmDormant => palette.ink3,
        NotchPhase::CompactPill | NotchPhase::ExpandedNotch => palette.accent,
    }
}

fn open_calendar_privacy_settings() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let _ = mtm;
    let Some(url) = NSURL::URLWithString(&NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars",
    )) else {
        return;
    };
    let workspace = NSWorkspace::sharedWorkspace();
    let _ = workspace.openURL(&url);
}

/// Auto Layout anchors for the panel's content band, below the titlebar.
///
/// The Settings panel is `FullSizeContentView`, so its content view spans the whole frame and the
/// content view's own top anchor sits under the traffic lights. `contentLayoutGuide` mirrors
/// `contentLayoutRect` (the titlebar band) and is updated by AppKit on resize/titlebar changes,
/// so it is the only correct top anchor for band-relative views. There is deliberately no
/// titlebar-height constant here.
/// The pane rectangle in the detail panel's coordinates, derived from the window's current
/// content layout rect and the detail panel. This is the single layout owner for every page
/// scroll: nothing copies a frame from another view.
fn pane_frame(ui: &Ui) -> NSRect {
    let detail_in_window = ui.detail.convertRect_toView(ui.detail.bounds(), None);
    let pane = glance_core::settings_geometry::pane_rect(
        core_rect(detail_in_window),
        core_rect(ui.window.contentLayoutRect()),
    );
    NSRect::new(
        NSPoint::new(f64::from(pane.x), f64::from(pane.y)),
        NSSize::new(f64::from(pane.width), f64::from(pane.height)),
    )
}

/// Sets every built pane scroll to the current pane rect. Called on install, on attach and
/// after every resize, so the active page and the retained hidden pages always match the
/// window's layout.
fn sync_page_frames(ui: &Ui) {
    for scroll in ui.scrolls.iter().flatten() {
        apply_pane_frame(scroll, ui);
    }
}

/// The one application of the pane rect. Setting a frame that already matches still runs the
/// scroll view's document layout, so an unchanged frame is left alone. A pane built after show
/// is not in `ui.scrolls` yet; `ensure_page` applies the rect to it directly before its build
/// turn, so the page is laid out at the width the user will see and the switch stays a
/// visibility toggle.
fn apply_pane_frame(scroll: &NSScrollView, ui: &Ui) {
    let frame = pane_frame(ui);
    let current = scroll.frame();
    if (current.origin.x - frame.origin.x).abs() > 0.5
        || (current.origin.y - frame.origin.y).abs() > 0.5
        || (current.size.width - frame.size.width).abs() > 0.5
        || (current.size.height - frame.size.height).abs() > 0.5
    {
        scroll.setFrame(frame);
    }
}

fn core_rect(rect: NSRect) -> glance_core::display::Rect {
    glance_core::display::Rect::new(
        rect.origin.x as f32,
        rect.origin.y as f32,
        rect.size.width as f32,
        rect.size.height as f32,
    )
}

fn content_layout_anchors(
    window: &NSWindow,
) -> Result<(Retained<NSLayoutYAxisAnchor>, Retained<NSLayoutYAxisAnchor>), String> {
    let guide = window
        .contentLayoutGuide()
        .ok_or_else(|| String::from("contentLayoutGuide missing"))?;
    // SAFETY: `contentLayoutGuide` is documented as an NSLayoutGuide; topAnchor/bottomAnchor are
    // its anchor properties.
    unsafe {
        let top: Retained<NSLayoutYAxisAnchor> = msg_send![&*guide, topAnchor];
        let bottom: Retained<NSLayoutYAxisAnchor> = msg_send![&*guide, bottomAnchor];
        Ok((top, bottom))
    }
}

/// Opens (or refocuses) the native Settings window on the main thread.
/// Builds the Settings panel shell with every static property applied but no content. Shared by
/// the real open path and the measurement-only pre-created shell.
fn make_settings_window(mtm: MainThreadMarker) -> Retained<views::SettingsWindow> {
    let palette = theme::palette();
    let nonactivating = activation_mode() == ActivationMode::NonactivatingPanel;
    let mut style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::FullSizeContentView;
    if nonactivating {
        style |= NSWindowStyleMask::NonactivatingPanel;
    }
    let window = views::SettingsWindow::new(
        mtm,
        NSRect::new(NSPoint::ZERO, NSSize::new(WINDOW_MIN_W, WINDOW_DEFAULT_H)),
        style,
    );
    if nonactivating {
        window.setBecomesKeyOnlyIfNeeded(false);
        window.setFloatingPanel(false);
        window.setHidesOnDeactivate(false);
        window.setWorksWhenModal(true);
        // A non-key open is a normal window: `orderFrontRegardless` brings it in front of the
        // user's normal-level window, and clicking another window puts it behind exactly like a
        // normal window. Only a keyed panel floats. The harness override keeps its level.
        let level = if std::env::var_os("GLANCE_SETTINGS_ABOVE_DISCORD").is_some() {
            objc2_app_kit::NSFloatingWindowLevel + 1
        } else {
            objc2_app_kit::NSNormalWindowLevel
        };
        window.setLevel(level);
    }
    window.setTitle(&NSString::from_str("Glance Settings"));
    if std::env::var_os("GLANCE_SETTINGS_ABOVE_DISCORD").is_some() {
        window.setLevel(objc2_app_kit::NSFloatingWindowLevel + 1);
    }
    window.setTitleVisibility(objc2_app_kit::NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setTitlebarSeparatorStyle(objc2_app_kit::NSTitlebarSeparatorStyle::None);
    window.setBackgroundColor(Some(&palette.canvas.color()));
    if let Some(dark) = theme::qa_dark_override() {
        views::set_window_for_appearance(&window, dark);
    }
    window.setOpaque(true);
    window.setMinSize(NSSize::new(WINDOW_MIN_W, WINDOW_MIN_H));
    window.setMaxSize(NSSize::new(WINDOW_MAX, WINDOW_MAX));
    // SAFETY: The window is live and this only toggles its close policy.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window
}

/// Measurement experiment (#84 target 3): create the empty panel shell before the open path.
/// `GLANCE_SETTINGS_SHELL=launch|hover`; anything else keeps the shipped never-create design.
pub fn precreate_shell() {
    precreate_shell_with(false);
}

/// Force the shell for the measurement probe, independent of the experiment env.
pub fn precreate_shell_forced() {
    precreate_shell_with(true);
}

fn precreate_shell_with(force: bool) {
    if PREBUILT_SHELL.with(|slot| slot.borrow().is_some()) {
        return;
    }
    let arg = gate_shell_arg();
    let mode = std::env::var("GLANCE_SETTINGS_SHELL")
        .ok()
        .or(arg)
        .unwrap_or_default();
    if !force && mode != "launch" && mode != "hover" {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let window = make_settings_window(mtm);
    let metrics = crate::memory::current_process_metrics();
    let mb = metrics
        .as_ref()
        .map(|m| m.phys_footprint_bytes as f64 / 1_048_576.0)
        .unwrap_or(0.0);
    let resident = metrics
        .as_ref()
        .map(|m| m.resident_bytes as f64 / 1_048_576.0)
        .unwrap_or(0.0);
    diag::event(Level::Debug, "settings.shell")
        .field("mode", mode)
        .field("mb", format_args!("{mb:.2}"))
        .field("resident_mb", format_args!("{resident:.2}"))
        .emit();
    PREBUILT_SHELL.with(|slot| *slot.borrow_mut() = Some(window));
}

fn gate_shell_arg() -> Option<String> {
    std::env::args().find_map(|arg| arg.strip_prefix("--gate-shell=").map(str::to_string))
}

/// Hook for the first real notch hover: the shell experiment only runs in `hover` mode.
pub fn precreate_shell_on_hover() {
    let arg = gate_shell_arg();
    let mode = std::env::var("GLANCE_SETTINGS_SHELL").ok().or(arg);
    if mode.as_deref() == Some("hover") {
        precreate_shell();
    }
}

/// Schedules the one-time Settings asset/text prewarm on an idle turn after launch.
pub fn schedule_prewarm() {
    let arm = || {
        scheduler::schedule_keyed_after(
            Duration::from_secs(2),
            ScheduleScope::GLOBAL,
            KEY_PREWARM,
            || {
                views::prewarm_text_system();
                let arg = gate_shell_arg();
                let mode = std::env::var("GLANCE_SETTINGS_SHELL").ok().or(arg);
                if mode.as_deref() == Some("launch") {
                    precreate_shell();
                }
            },
        );
    };
    if MainThreadMarker::new().is_some() {
        arm();
    } else {
        schedule_main(arm);
    }
}

fn legacy_surface_for_phase(phase: NotchPhase) -> SurfaceState {
    match phase {
        NotchPhase::DeepDormant => SurfaceState::Released,
        NotchPhase::WarmDormant | NotchPhase::CompactPill | NotchPhase::ExpandedNotch => {
            SurfaceState::Live
        }
    }
}

pub fn open_or_focus(
    request: SettingsRequest,
    focused: bool,
    position: Option<(f64, f64)>,
) -> Result<SettingsWindowStatus, String> {
    let surface = legacy_surface_for_phase(request.phase);
    open_or_focus_with_surface(request, surface, focused, position)
}

pub fn open_or_focus_with_surface(
    request: SettingsRequest,
    surface: SurfaceState,
    focused: bool,
    position: Option<(f64, f64)>,
) -> Result<SettingsWindowStatus, String> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| String::from("native Settings must open on the main thread"))?;
    if let Some((x, y)) = position {
        LAST_POSITION.with(|saved| *saved.borrow_mut() = Some((x, y)));
    }
    (request.on_recheck_calendar)();
    diag::event(Level::Info, "settings.request")
        .field("stage", "request")
        .emit();
    let existing = WINDOW.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|open| (open.status.clone(), open.controller.clone()))
    });
    if let Some((status, controller)) = existing {
        if status.is_open() {
            let scope = controller.schedule_scope();
            scheduler::schedule_keyed_next_turn(scope, KEY_REOPEN, move || {
                controller.reopen(request, surface, focused);
            });
            return Ok(status);
        }
        if status.is_pending() {
            // A build is already running; the next open will reuse it.
            return Ok(status);
        }
        WINDOW.with(|slot| *slot.borrow_mut() = None);
    }
    let controller = SettingsWindowController::new(mtm, &request)?;
    diag::event(Level::Debug, "settings.request")
        .field("stage", "controller")
        .emit();
    CURRENT_CONTROLLER.with(|slot| *slot.borrow_mut() = Some(controller.clone()));
    let status = controller.ivars().status.clone();
    status.set_pending_open(true);
    WINDOW.with(|slot| {
        *slot.borrow_mut() = Some(OpenWindow {
            id: controller.ivars().id,
            controller: controller.clone(),
            status: status.clone(),
        });
    });
    // Build on the next main run-loop turn: `open_or_focus` is called from inside a Rune frame,
    // and a 100 ms AppKit build there stalls the notch animation for a dozen frames.
    let builder = controller.clone();
    let scope = controller.schedule_scope();
    scheduler::schedule_keyed_next_turn(scope, KEY_OPEN_CONFIGURE, move || {
        if let Err(err) = builder.configure_and_show(request, surface, focused) {
            crate::objc_guard::guarded_void("configure_and_show_failure", || {
                builder.fail_build(&err);
            });
        }
    });
    Ok(status)
}

/// Pushes a live snapshot into an already-open window. A closed/missing window is a no-op.
pub fn sync(state: SettingsSync) {
    let surface = legacy_surface_for_phase(state.phase);
    sync_with_surface(state, surface);
}

/// Pushes a live snapshot with the explicit surface tier.
pub fn sync_with_surface(state: SettingsSync, surface: SurfaceState) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.sync(state, surface);
    }
}

/// Requests close on the main thread from any caller.
pub fn close_active() {
    if MainThreadMarker::new().is_some() {
        let controller =
            WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
        if let Some(controller) = controller {
            controller.close();
        }
    } else {
        schedule_main(close_active);
    }
}

/// Dispatches cross-thread work onto AppKit's main queue, guarded against unwinding.
fn schedule_main(work: impl FnOnce() + Send + 'static) {
    let work = std::sync::Mutex::new(Some(work));
    let block = crate::objc_guard::guarded_block0("schedule_main", move || {
        if let Some(work) = work.lock().ok().and_then(|mut slot| slot.take()) {
            work();
        }
    });
    // SAFETY: `mainQueue` is thread-safe and copies the block; the block only touches
    // main-thread state when the main queue runs it.
    unsafe {
        objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&block);
    }
}

/// Last on-screen AppKit origin, reused by the next lazy open.
pub fn last_position() -> Option<(f64, f64)> {
    LAST_POSITION.with(|position| *position.borrow())
}

/// Number of live telemetry worker threads (the gate asserts zero after a close).
pub fn live_telemetry_workers() -> u64 {
    telemetry::live_workers()
}

/// Whether a native Settings window currently exists.
pub fn is_open() -> bool {
    WINDOW.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|open| open.status.is_open())
    })
}

/// The active window's number, for live harnesses.
pub fn window_number() -> Option<u32> {
    WINDOW.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|open| open.status.window_number())
    })
}

// QA harness helpers ---------------------------------------------------------------------------

/// QA-only: a QA screenshot child is launched as an accessory (`LSUIElement`), so AppKit will
/// not draw key-window traffic lights or deliver focus events until it is activated. Activation
/// keeps the accessory policy (no Dock tile) and never runs in normal Glance: Settings must not
/// take activation by itself (#48).
pub fn qa_activate_app() {
    if crate::shadow_host::active_shadow_level().is_some() {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.activate();
    let current = NSRunningApplication::currentApplication();
    // `ignoringOtherApps` is deprecated on macOS 14 but is still the only way a harness-launched
    // accessory process can take the foreground from a terminal; it is QA-only and never runs in
    // normal Glance.
    #[allow(deprecated)]
    let options = NSApplicationActivationOptions::ActivateAllWindows
        | NSApplicationActivationOptions::ActivateIgnoringOtherApps;
    let _ = current.activateWithOptions(options);
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.ivars().qa_force_active.set(true);
        if let Some(window) = controller
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        {
            window.makeKeyAndOrderFront(None);
            window.makeKeyWindow();
        }
    }
}

pub fn qa_select_pane(index: usize) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.qa_select_pane(index);
    }
}

pub fn qa_resize(width: f64, height: f64) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.qa_resize(width, height);
    }
}

pub fn qa_active_tab() -> Option<usize> {
    WINDOW.with(|slot| {
        let guard = slot.borrow();
        let open = guard.as_ref()?;
        Some(tab_index(
            open.controller
                .ivars()
                .session
                .borrow()
                .model()
                .active_tab(),
        ))
    })
}

/// QA-only: the status label the Settings footer currently shows.
pub fn qa_phase_label() -> Option<String> {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let controller = controller?;
    let guard = controller.ivars().ui.borrow();
    let label = guard.as_ref()?.sidebar_phase.stringValue();
    Some(label.to_string())
}

pub fn qa_display_titles() -> Vec<String> {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let Some(controller) = controller else {
        return Vec::new();
    };
    let guard = controller.ivars().ui.borrow();
    let Some(ui) = guard.as_ref() else {
        return Vec::new();
    };
    let Some(general) = ui.general.as_ref() else {
        return Vec::new();
    };
    (0..general.display_popup.numberOfItems())
        .map(|index| general.display_popup.itemTitleAtIndex(index).to_string())
        .collect()
}

/// QA-only: the interactive controls one pane declares (the geometry check's roster for it).
pub fn qa_tab_controls(tab: SettingsTab) -> &'static [&'static str] {
    pages::expected_controls(tab)
}

/// QA-only: every identifier the panes declare as an interactive control, de-duplicated across
/// panes. This is the same roster the geometry check verifies, so the live inventory tests assert
/// against the product's typed seam instead of a second hand-kept list.
pub fn qa_expected_controls() -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = [
        SettingsTab::General,
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
    ]
    .into_iter()
    .flat_map(pages::expected_controls)
    .copied()
    .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// QA-only: every identifier the panes declare as a layout row, de-duplicated across panes.
pub fn qa_expected_rows() -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = [
        SettingsTab::General,
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
    ]
    .into_iter()
    .flat_map(pages::expected_rows)
    .copied()
    .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub fn qa_sample_memory_now() {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        let should = controller
            .ivars()
            .session
            .borrow()
            .model()
            .should_poll_telemetry();
        let before = controller
            .ivars()
            .session
            .borrow()
            .model()
            .telemetry()
            .footprint_mb();
        let sampled = controller.ivars().session.borrow_mut().refresh_telemetry();
        let after = controller
            .ivars()
            .session
            .borrow()
            .model()
            .telemetry()
            .footprint_mb();
        eprintln!(
            "QA_SAMPLE should={should} before={before:.1} after={after:.1} sampled={sampled}"
        );
        if sampled {
            controller.ivars().status.set_pending(false);
            controller.apply_snapshot();
            controller.publish_status();
            let tooltip = controller
                .ivars()
                .ui
                .borrow()
                .as_ref()
                .and_then(|ui| ui.memory.as_ref())
                .and_then(|memory| memory.peak_label.toolTip())
                .map(|text| text.to_string());
            eprintln!("QA_TOOLTIP {tooltip:?}");
        }
    }
}

pub fn qa_click_refresh() {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.refresh_session();
    }
}

pub fn qa_inject_memory_mb(mb: f64) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let Some(controller) = controller else {
        return;
    };
    let mut session = controller.ivars().session.borrow_mut();
    let mut sample = session.model().telemetry().clone();
    sample.footprint_bytes = (mb * glance_core::telemetry::MIB) as u64;
    sample.footprint_peak_bytes = sample.footprint_peak_bytes.max(sample.footprint_bytes);
    sample.resident_bytes = sample.footprint_bytes;
    sample.unaccounted_bytes = Some(sample.footprint_bytes as i64);
    session.model_mut().update_telemetry(sample);
    drop(session);
    controller.apply_snapshot();
    controller.publish_status();
}

pub fn qa_set_appearance(dark: bool) {
    theme::set_qa_dark(Some(dark));
    if let Some(mtm) = MainThreadMarker::new() {
        views::set_window_appearance(mtm, dark);
    }
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.apply_snapshot();
    }
}

/// QA-only: set the app appearance before the Settings window exists, so a light-theme capture
/// does not pay a full runtime appearance transition.
pub fn qa_prepare_appearance(dark: bool) {
    // Window-local: `configure` applies this to the Settings window only. Never repaint the
    // whole accessory app for a light capture (that allocates a second appearance pass and
    // makes the process look like it leaked ~20 MB).
    theme::set_qa_dark(Some(dark));
}

pub fn qa_redraw() {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.qa_redraw();
    }
}

pub fn qa_scroll(bottom: bool) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.qa_scroll(bottom);
    }
}

pub fn qa_focus(kind: &str) -> bool {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    controller.is_some_and(|controller| controller.qa_focus(kind))
}

/// QA-only: the realized sidebar rows as `(selected, hovered)` in row order.
pub fn qa_sidebar_rows() -> Vec<(bool, bool)> {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let Some(controller) = controller else {
        return Vec::new();
    };
    let table = {
        let guard = controller.ivars().ui.borrow();
        let Some(ui) = guard.as_ref() else {
            return Vec::new();
        };
        ui.table.clone()
    };
    let mut rows = Vec::new();
    for row in 0..table.numberOfRows() {
        let Some(row_view) = table.rowViewAtRow_makeIfNecessary(row, false) else {
            continue;
        };
        let selected = row_view.isSelected();
        // SAFETY: The row view is GlanceSettingsSidebarRow, whose `isHovered` is defined above.
        let hovered: bool = unsafe { msg_send![&*row_view, isHovered] };
        rows.push((selected, hovered));
    }
    rows
}

/// QA-only: deliver the tracking-area enter callback the WindowServer would send for `row`.
/// Synthetic mouse-moved events do not update tracking areas in an inactive window, so the
/// harness calls the same NSEvent callback the tracking area calls.
pub fn qa_hover_row(row: usize) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let Some(controller) = controller else {
        return;
    };
    let table = {
        let guard = controller.ivars().ui.borrow();
        let Some(ui) = guard.as_ref() else {
            return;
        };
        ui.table.clone()
    };
    let Some(row_view) = table.rowViewAtRow_makeIfNecessary(row as isize, false) else {
        return;
    };
    // SAFETY: `NSEvent` is only used as the callback's argument; the row ignores it.
    let event = unsafe {
        objc2_app_kit::NSEvent::enterExitEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_trackingNumber_userData(
            objc2_app_kit::NSEventType::MouseEntered,
            NSPoint::ZERO,
            objc2_app_kit::NSEventModifierFlags::empty(),
            0.0,
            table.window().map_or(0, |window| window.windowNumber()),
            None,
            0,
            0,
            std::ptr::null_mut(),
        )
    };
    if let Some(event) = event {
        // SAFETY: The row view is live and `mouseEntered:` is its own NSResponder method.
        let _: () = unsafe { msg_send![&*row_view, mouseEntered: &*event] };
    }
}

pub fn qa_selected_row_count() -> usize {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let Some(controller) = controller else {
        return 0;
    };
    let guard = controller.ivars().ui.borrow();
    let Some(ui) = guard.as_ref() else {
        return 0;
    };
    ui.table.selectedRowIndexes().count()
}

/// QA-only: a sidebar row rectangle in window coordinates.
/// Writes the screen rects the real-input driver clicks (window-server coordinates).
pub fn write_real_input_targets() -> bool {
    let Some(window) = gate_current_window() else {
        return false;
    };
    let Ok(root) = glance_core::data_root::DataRoot::resolve() else {
        return false;
    };
    std::fs::create_dir_all(root.logs_dir()).ok();
    let path = root.log_file("GlanceDev-targets.log");
    if let Some(content) = window.contentView() {
        content.layoutSubtreeIfNeeded();
    }
    let mut text = String::new();
    let frame = window.frame();
    diag::event(Level::Debug, "settings.targets")
        .field("frame", format_args!("{frame:?}"))
        .field(
            "content",
            format_args!("{:?}", window.contentView().map(|view| view.frame())),
        )
        .field(
            "screen",
            format_args!("{:?}", window.screen().map(|screen| screen.visibleFrame())),
        )
        .emit();
    text.push_str(&format!(
        "window x={:.1} y={:.1} w={:.1} h={:.1} number={}\n",
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
        window.windowNumber()
    ));
    for row in 0..3 {
        if let Some(rect) = qa_sidebar_row_rect(row) {
            // row rect is in window coordinates; convert to screen (bottom-left origin).
            let screen = window.convertRectToScreen(rect);
            text.push_str(&format!(
                "row index={row} x={:.1} y={:.1} w={:.1} h={:.1}\n",
                screen.origin.x, screen.origin.y, screen.size.width, screen.size.height
            ));
        }
    }
    if let Some(content) = window.contentView() {
        for id in ["auto-switch", "display", "motion-speed", "motion-preview"] {
            if let Some(view) = qa_find_view(&content, id) {
                // SAFETY: the view is live in this window.
                let rect: NSRect = unsafe {
                    msg_send![&*view, convertRect: view.bounds(), toView: std::ptr::null::<NSView>()]
                };
                let screen = window.convertRectToScreen(rect);
                text.push_str(&format!(
                    "ctl id={id} x={:.1} y={:.1} w={:.1} h={:.1}\n",
                    screen.origin.x, screen.origin.y, screen.size.width, screen.size.height
                ));
            }
        }
        // Permanent real-input assertion: every enabled control in the active pane must be the
        // view a click at its centre actually reaches. A stale pane-scroll frame made the whole
        // detail area hit the clip view instead, while synthetic performClick masked it.
        let active = WINDOW.with(|slot| {
            let guard = slot.try_borrow().ok()?;
            let open = guard.as_ref()?;
            let ui = open.controller.ivars().ui.try_borrow().ok()?;
            let ui = ui.as_ref()?;
            let scroll = ui.page_scroll.as_ref()?;
            let clip = scroll.contentView();
            // SAFETY: the clip view is live; its bounds are ordinary geometry.
            let visible: NSRect = unsafe {
                msg_send![&*clip, convertRect: clip.bounds(), toView: std::ptr::null::<NSView>()]
            };
            Some((ui.pane, ui.pages[ui.pane].clone(), visible))
        });
        if let Some((pane, Some(page), visible)) = active {
            let mut ordinal = 0;
            collect_page_controls(
                &page,
                &content,
                &window,
                visible,
                pane,
                &mut ordinal,
                &mut text,
            );
        }
    }
    // The real-input driver polls this file; write+rename so it never reads a truncated or
    // half-written snapshot.
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        std::fs::rename(&tmp, &path).is_ok()
    } else {
        false
    }
}

/// Frames of the window and its layout chain, for the gate's geometry evidence.
pub fn gate_frame_report() -> String {
    let Some(window) = gate_current_window() else {
        return String::from("no-window");
    };
    let mut report = format!("win={:?}", window.frame());
    if let Some(content) = window.contentView() {
        report.push_str(&format!(" content={:?}", content.frame()));
        for view in content.subviews().iter() {
            let name = objc2::runtime::AnyObject::class(&view)
                .name()
                .to_string_lossy()
                .into_owned();
            report.push_str(&format!(" {name}={:?}", view.frame()));
        }
        let page = WINDOW.with(|slot| {
            let Ok(guard) = slot.try_borrow() else {
                return String::new();
            };
            let Some(open) = guard.as_ref() else {
                return String::new();
            };
            let Ok(ui) = open.controller.ivars().ui.try_borrow() else {
                return String::new();
            };
            let Some(ui) = ui.as_ref() else {
                return String::new();
            };
            let Some(scroll) = ui.page_scroll.as_ref() else {
                return String::from(" page_scroll=none");
            };
            let mut text = format!(" page_scroll={:?}", scroll.frame());
            if let Some(doc) = scroll.documentView() {
                text.push_str(&format!(" doc={:?}", doc.frame()));
            }
            text
        });
        report.push_str(&page);
    }
    report
}

/// Result of one live layout audit of the Settings panel (#84 follow-up).
#[derive(Debug)]
pub struct GateLayoutAudit {
    pub failures: Vec<String>,
    pub report: String,
}

fn rects_intersect(a: NSRect, b: NSRect) -> bool {
    let left = a.origin.x.max(b.origin.x);
    let right = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
    let bottom = a.origin.y.max(b.origin.y);
    let top = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
    right - left > 0.5 && top - bottom > 0.5
}

/// Views that carry user-visible content (text, logo, controls). Background panels and layout
/// containers are deliberately excluded: the traffic lights are allowed to sit over the sidebar
/// canvas, not over anything the user reads or clicks.
fn layout_content_class(class: &str) -> bool {
    matches!(
        class,
        "GlanceSettingsLabel"
            | "GlanceSettingsLogoView"
            | "GlanceSettingsImage"
            | "GlanceSettingsToggle"
            | "GlanceSettingsFocusButton"
            | "GlanceSettingsBar"
            | "GlanceSettingsNotchPreview"
            | "GlanceSettingsNavCell"
            | "GlanceSettingsSidebarRow"
            | "NSButton"
            | "NSPopUpButton"
            | "NSSegmentedControl"
            | "NSSlider"
            | "NSTextField"
            | "NSBox"
    )
}

fn collect_layout_views(view: &NSView, content: &NSView, out: &mut Vec<(String, NSRect)>) {
    for sub in view.subviews().iter() {
        if sub.isHiddenOrHasHiddenAncestor() {
            continue;
        }
        let class = objc2::runtime::AnyObject::class(&sub)
            .name()
            .to_string_lossy()
            .into_owned();
        if layout_content_class(&class) {
            let rect = sub.convertRect_toView(sub.bounds(), Some(content));
            if rect.size.width > 0.5 && rect.size.height > 0.5 {
                out.push((class, rect));
            }
        }
        collect_layout_views(&sub, content, out);
    }
}

fn collect_page_title(
    view: &NSView,
    content: &NSView,
    expected: &str,
    best: &mut Option<(f64, NSRect)>,
) {
    for sub in view.subviews().iter() {
        if sub.isHiddenOrHasHiddenAncestor() {
            continue;
        }
        let class = objc2::runtime::AnyObject::class(&sub)
            .name()
            .to_string_lossy()
            .into_owned();
        if class == "GlanceSettingsLabel" {
            // SAFETY: every GlanceSettingsLabel is an NSTextField; stringValue is its property.
            let value: Retained<NSString> = unsafe { msg_send![&*sub, stringValue] };
            if value.to_string() == expected {
                let rect = sub.convertRect_toView(sub.bounds(), Some(content));
                let replace = match best {
                    Some((height, _)) => rect.size.height > *height,
                    None => true,
                };
                if replace {
                    *best = Some((rect.size.height, rect));
                }
            }
        }
        collect_page_title(&sub, content, expected, best);
    }
}

/// Audits the live panel against the audited v1.3.2 titlebar-band layout:
/// - the band comes from `contentLayoutRect`, never a constant;
/// - no traffic-light rect intersects a content view;
/// - the page title and sidebar first item stay below the band;
/// - the page keeps 24 pt horizontal padding;
/// - when scrolled, the scroll view clips content at band + 8.
///
/// Runs on the main thread against the real window; the optional capture uses the window's own
/// theme frame (the same pixels the user sees, including the traffic lights).
pub fn gate_layout_audit(tag: &str, capture_path: Option<&str>) -> GateLayoutAudit {
    let mut failures = Vec::new();
    let mut report = format!("tag={tag}");
    let Some(window) = gate_current_window() else {
        failures.push(format!("target8 layout={tag} no-window"));
        return GateLayoutAudit { failures, report };
    };
    let Some(content) = window.contentView() else {
        failures.push(format!("target8 layout={tag} no-content"));
        return GateLayoutAudit { failures, report };
    };
    let hidden = std::env::var("GLANCE_VHIDDEN").ok().as_deref() == Some("1");
    if !hidden {
        window.displayIfNeeded();
    }
    content.layoutSubtreeIfNeeded();
    let Some((page_scroll, bar_separator, detail, table)) = WINDOW.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let open = slot.as_ref()?;
        let ui = open.controller.ivars().ui.try_borrow().ok()?;
        let ui = ui.as_ref()?;
        Some((
            ui.page_scroll.clone()?,
            ui.bar_separator.clone(),
            ui.detail.clone(),
            ui.table.clone(),
        ))
    }) else {
        failures.push(format!("target8 layout={tag} no-ui"));
        return GateLayoutAudit { failures, report };
    };

    let content_bounds = content.bounds();
    let content_w = content_bounds.size.width;
    let content_h = content_bounds.size.height;
    let layout_rect = window.contentLayoutRect();
    let band = content.convertRect_fromView(layout_rect, None);
    let band_top = band.origin.y + band.size.height;
    let band_height = (content_h - band.size.height).max(0.0);
    let page_rect = page_scroll.convertRect_toView(page_scroll.bounds(), Some(&content));
    let clip = page_scroll.contentView();
    let clip_rect = clip.convertRect_toView(clip.bounds(), Some(&content));
    let detail_rect = detail.convertRect_toView(detail.bounds(), Some(&content));
    let scrolled = clip.bounds().origin.y > 0.5;
    let page_gap = band_top - page_rect.origin.y - page_rect.size.height;
    let pad_left = page_rect.origin.x - detail_rect.origin.x;
    let pad_right =
        detail_rect.origin.x + detail_rect.size.width - (page_rect.origin.x + page_rect.size.width);
    report.push_str(&format!(
        " content={content_w:.1}x{content_h:.1} band_top={band_top:.1} band_height={band_height:.1} page_top_gap={page_gap:.1} pad_left={pad_left:.1} pad_right={pad_right:.1} scrolled={scrolled}"
    ));

    // The titlebar band exists and sits at the top of the full-size content view.
    if band_height < 20.0 {
        failures.push(format!(
            "target8 layout={tag} band_height={band_height:.1} (contentLayoutRect not a titlebar band)"
        ));
    }
    if (content_h - (band_top + band_height)).abs() > 1.0 {
        failures.push(format!(
            "target8 layout={tag} band_top={band_top:.1} band_height={band_height:.1} content_h={content_h:.1} (band must occupy the top of the content)"
        ));
    }

    // The page stays 8 pt below the band and keeps 24 pt on both sides at every size.
    if page_gap < 7.5 {
        failures.push(format!(
            "target8 layout={tag} page_top_gap={page_gap:.1} (need >= 8 below the band)"
        ));
    }
    if pad_left < 23.5 || pad_right < 23.5 {
        failures.push(format!(
            "target8 layout={tag} pad_left={pad_left:.1} pad_right={pad_right:.1} (need 24)"
        ));
    }

    // No user-visible content may sit under the traffic lights.
    use objc2_app_kit::NSWindowButton;
    let mut lights = Vec::new();
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(button) = window.standardWindowButton(kind) {
            let rect = button.convertRect_toView(button.bounds(), Some(&content));
            report.push_str(&format!(" light={rect:?}"));
            lights.push(rect);
        }
    }
    if lights.len() != 3 {
        failures.push(format!(
            "target8 layout={tag} traffic_lights={} (need 3)",
            lights.len()
        ));
    }
    let mut views = Vec::new();
    collect_layout_views(&content, &content, &mut views);
    report.push_str(&format!(" content_views={}", views.len()));
    for (class, rect) in &views {
        for light in &lights {
            if rects_intersect(*light, *rect) {
                failures.push(format!(
                    "target8 layout={tag} traffic_light_intersects={class} rect={rect:?} light={light:?}"
                ));
                break;
            }
        }
    }

    // Sidebar: the first row must clear the traffic-light band by >= 52 pt (audited: 111 pt).
    let row = table.rectOfRow(0);
    let row_rect = table.convertRect_toView(row, Some(&content));
    let row_top_from_top = content_h - (row_rect.origin.y + row_rect.size.height);
    report.push_str(&format!(" first_row_top={row_top_from_top:.1}"));
    if row_top_from_top < 51.5 {
        failures.push(format!(
            "target8 layout={tag} first_row_top={row_top_from_top:.1} (need >= 52)"
        ));
    }

    if scrolled {
        // The clip is fixed below the band; scrolled document content cannot draw over it.
        if clip_rect.origin.y + clip_rect.size.height > band_top - 7.5 {
            failures.push(format!(
                "target8 layout={tag} scrolled clip_top={:.1} band_top={band_top:.1}",
                clip_rect.origin.y + clip_rect.size.height
            ));
        }
        if bar_separator.isHidden() {
            failures.push(format!("target8 layout={tag} scrolled bar_hairline=hidden"));
        }
        if let Some(document) = page_scroll.documentView() {
            let doc_height = document.bounds().size.height;
            let clip_height = clip.bounds().size.height;
            report.push_str(&format!(
                " doc_height={doc_height:.1} clip_height={clip_height:.1}"
            ));
            if doc_height <= clip_height + 1.0 {
                failures.push(format!(
                    "target8 layout={tag} scrolled document_not_taller doc={doc_height:.1} clip={clip_height:.1}"
                ));
            }
        }
    } else {
        // At the top the pane title is the first content in the page, exactly band + 8 down.
        let mut title = None;
        if let Some(document) = page_scroll.documentView() {
            collect_page_title(&document, &content, "General", &mut title);
        }
        match title {
            Some((_, rect)) => {
                let title_gap = band_top - (rect.origin.y + rect.size.height);
                report.push_str(&format!(" title_top_gap={title_gap:.1} title={rect:?}"));
                if title_gap < 7.5 {
                    failures.push(format!(
                        "target8 layout={tag} title_top_gap={title_gap:.1} (need >= 8 below the band)"
                    ));
                }
            }
            None => failures.push(format!("target8 layout={tag} page_title=missing")),
        }
    }

    if let Some(path) = capture_path {
        let captured = if hidden {
            u32::try_from(window.windowNumber())
                .ok()
                .is_some_and(|id| views::capture_window_id_png(id, path))
        } else {
            views::capture_window_png(&window, path)
        };
        report.push_str(&format!(" capture={path} captured={captured}"));
        if !captured {
            failures.push(format!("target8 layout={tag} capture_failed={path}"));
        }
    }

    report.push_str(&format!(" failures={}", failures.len()));
    GateLayoutAudit { failures, report }
}

/// The open Settings window, for the gate module.
fn gate_current_window() -> Option<Retained<views::SettingsWindow>> {
    WINDOW.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let open = slot.as_ref()?;
        let ui = open.controller.ivars().ui.try_borrow().ok()?;
        ui.as_ref().map(|ui| ui.window.clone())
    })
}

pub fn qa_sidebar_row_rect(row: usize) -> Option<NSRect> {
    let controller =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))?;
    let table = {
        let guard = controller.ivars().ui.borrow();
        let ui = guard.as_ref()?;
        ui.table.clone()
    };
    let rect = table.rectOfRow(row as isize);
    // SAFETY: The table is live; converting its own row rect to window coordinates.
    Some(unsafe { msg_send![&*table, convertRect: rect, toView: std::ptr::null::<NSView>()] })
}

/// QA-only: re-apply the live snapshot (used by memory-feedback coverage).
/// QA-only: dump the Settings view/layer tree and the per-class drawRect counters.
pub fn qa_ca_report(tag: &str) -> String {
    let window = WINDOW.with(|slot| {
        slot.borrow().as_ref().and_then(|open| {
            open.controller
                .ivars()
                .ui
                .borrow()
                .as_ref()
                .map(|ui| ui.window.clone())
        })
    });
    let Some(window) = window else {
        return String::from("no-window");
    };
    let Some(content) = window.contentView() else {
        return String::from("no-content");
    };
    ca_trace::report(&content, tag)
}

/// QA-only: clear the per-class drawRect counters before a measured interval.
pub fn qa_ca_reset_draws() {
    ca_trace::reset_draws();
}

pub fn qa_apply_snapshot() {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.apply_snapshot();
        controller.publish_status();
    }
}

/// QA-only status tuple: open, ready, visible, pending timer, displayed MB, window number.
pub type QaStatus = (bool, bool, bool, bool, Option<f64>, Option<u32>);

/// QA-only Preview state: the running clock, its real progress and the completed run count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewState {
    pub running: bool,
    /// A fraction of the preview clock in `[0, 1]`, measured from the product's start instant.
    pub progress: f64,
    pub runs: u64,
}

/// QA-only: every live status flag, so lifecycle tests read the same atomics the host reads.
/// QA-only: first-open state (open, key, app active, window number).
/// QA-only: run a closure on the AppKit main queue (safe wrapper for harness code that cannot
/// use `unsafe` itself).
pub fn qa_schedule_main(work: impl FnOnce() + Send + 'static) {
    let work = std::sync::Mutex::new(Some(work));
    let block = crate::objc_guard::guarded_block0("qa_schedule_main", move || {
        if let Some(work) = work.lock().ok().and_then(|mut slot| slot.take()) {
            work();
        }
    });
    // SAFETY: mainQueue is thread-safe and copies the block; the block only touches main-thread
    // state when the main queue runs it.
    unsafe {
        objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&block);
    }
}

pub fn qa_cold_state() -> (bool, bool, bool, Option<u32>) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let Some(controller) = controller else {
        return (false, false, false, None);
    };
    let window = controller
        .ivars()
        .ui
        .borrow()
        .as_ref()
        .map(|ui| ui.window.clone());
    let key = window.as_ref().is_some_and(|window| window.isKeyWindow());
    let number = window.as_ref().and_then(|window| {
        u32::try_from(window.windowNumber())
            .ok()
            .filter(|n| *n != 0)
    });
    let active =
        MainThreadMarker::new().is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive());
    (is_open(), key, active, number)
}

/// QA-only: click a sidebar row and a control in the first-open window; return `(tab_ok,
/// control_ok)`. Uses synthesized events through the real window.
/// QA-only: click Preview in the first-open window and report whether the local animation ran.
pub fn qa_cold_preview_probe() -> bool {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let Some(controller) = controller else {
        return false;
    };
    let window = controller
        .ivars()
        .ui
        .borrow()
        .as_ref()
        .map(|ui| ui.window.clone());
    let Some(window) = window else {
        return false;
    };
    let Some(content) = window.contentView() else {
        return false;
    };
    let Some(control) = qa_find_view(&content, "motion-preview") else {
        return false;
    };
    // SAFETY: The control is live in this window's hierarchy.
    let rect: NSRect = unsafe {
        msg_send![&*control, convertRect: control.bounds(), toView: std::ptr::null::<NSView>()]
    };
    let _ = qa_click_point(
        &window,
        NSPoint::new(
            rect.origin.x + rect.size.width / 2.0,
            rect.origin.y + rect.size.height / 2.0,
        ),
    );
    qa_spin(0.1);
    let _captured = qa_capture_screen("preview-expanded.png");
    qa_preview_state().is_some_and(|state| state.running || state.runs > 0)
}

pub fn qa_cold_click_probe() -> (bool, bool) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    let Some(controller) = controller else {
        return (false, false);
    };
    let window = controller
        .ivars()
        .ui
        .borrow()
        .as_ref()
        .map(|ui| ui.window.clone());
    let Some(window) = window else {
        return (false, false);
    };
    let Some(media_rect) = qa_sidebar_row_rect(1) else {
        return (false, false);
    };
    if std::env::var_os("GLANCE_COLD_DEBUG").is_some() {
        let content = window.contentView();
        let point = NSPoint::new(
            media_rect.origin.x + media_rect.size.width - 8.0,
            media_rect.origin.y + media_rect.size.height / 2.0,
        );
        let hit = content.as_ref().and_then(|content| content.hitTest(point));
        let hit_class = hit.as_ref().map(|view| {
            objc2::runtime::AnyObject::class(view)
                .name()
                .to_string_lossy()
                .into_owned()
        });
        let responder_class = window.firstResponder().map(|responder| {
            objc2::runtime::AnyObject::class(&responder)
                .name()
                .to_string_lossy()
                .into_owned()
        });
        eprintln!(
            "COLD_PROBE_DEBUG key={} active={} hit={hit_class:?} responder={responder_class:?} point={point:?}",
            window.isKeyWindow(),
            MainThreadMarker::new()
                .is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive()),
        );
    }
    let _ = qa_click_point(
        &window,
        NSPoint::new(
            media_rect.origin.x + media_rect.size.width - 8.0,
            media_rect.origin.y + media_rect.size.height / 2.0,
        ),
    );
    qa_spin(0.15);
    let tab_ok = qa_active_tab() == Some(1);
    let Some(general_rect) = qa_sidebar_row_rect(0) else {
        return (tab_ok, false);
    };
    let _ = qa_click_point(
        &window,
        NSPoint::new(
            general_rect.origin.x + general_rect.size.width / 2.0,
            general_rect.origin.y + general_rect.size.height / 2.0,
        ),
    );
    qa_spin(0.1);
    let before = controller
        .ivars()
        .session
        .borrow()
        .model()
        .config()
        .auto_switch_display;
    let Some(content) = window.contentView() else {
        return (tab_ok, false);
    };
    let Some(control) = qa_find_view(&content, "auto-switch") else {
        return (tab_ok, false);
    };
    // SAFETY: The control is live in this window's hierarchy.
    let rect: NSRect = unsafe {
        msg_send![&*control, convertRect: control.bounds(), toView: std::ptr::null::<NSView>()]
    };
    let _ = qa_click_point(
        &window,
        NSPoint::new(
            rect.origin.x + rect.size.width / 2.0,
            rect.origin.y + rect.size.height / 2.0,
        ),
    );
    qa_spin(0.15);
    let after = controller
        .ivars()
        .session
        .borrow()
        .model()
        .config()
        .auto_switch_display;
    (tab_ok, after != before)
}

pub fn qa_status() -> Option<QaStatus> {
    WINDOW.with(|slot| {
        slot.borrow().as_ref().map(|open| {
            (
                open.status.is_open(),
                open.status.is_ready(),
                open.status.is_visible(),
                open.status.has_pending_timer(),
                open.status.displayed_mb(),
                open.status.window_number(),
            )
        })
    })
}

/// QA-only: the current Settings click-to-key gate phase (#155).
pub fn qa_key_handover_phase() -> Option<SettingsKeyPhase> {
    WINDOW.with(|slot| {
        let slot = slot.borrow();
        let open = slot.as_ref()?;
        let ui = open.controller.ivars().ui.borrow();
        ui.as_ref().map(|ui| ui.window.key_handover_phase())
    })
}

/// QA-only: take the keyboard for a hidden interaction-matrix keyboard scenario.
///
/// The matrix opens Settings in background mode on purpose; its keyboard scenarios need a key
/// window without activating the test process. This is the explicit virtual-focus entry the
/// test used before the #155 click gate existed. It is never reachable from product code and
/// does not change `settings_may_take_keys`.
pub fn qa_take_keyboard() -> bool {
    if crate::shadow_host::active_shadow_level().is_some() {
        return false;
    }
    let window = WINDOW.with(|slot| {
        slot.borrow().as_ref().and_then(|open| {
            open.controller
                .ivars()
                .ui
                .borrow()
                .as_ref()
                .map(|ui| ui.window.clone())
        })
    });
    let Some(window) = window else {
        return false;
    };
    window.allow_key_request();
    window.makeKeyWindow();
    window.isKeyWindow()
}

/// QA-only: exercise the key-window path without activating the application.
pub fn qa_simulate_key_window() {
    if crate::shadow_host::active_shadow_level().is_some() {
        return;
    }
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.ivars().qa_force_active.set(true);
        controller.window_became_key();
    }
}

/// QA-only: live registrations owned by the current Settings window.
pub fn qa_observer_count() -> usize {
    WINDOW.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or(0, |open| open.controller.ivars().observer_count.get())
    })
}

/// QA-only: the controller's one-shot telemetry deadline plus the Preview deadline.
pub fn qa_timer_count() -> usize {
    WINDOW.with(|slot| {
        slot.borrow().as_ref().map_or(0, |open| {
            let scope = open.controller.schedule_scope();
            usize::from(scheduler::has_pending_key(scope, KEY_TELEMETRY))
                + usize::from(scheduler::has_pending_key(scope, KEY_PREVIEW_FINISHED))
        })
    })
}

/// QA-only: the Preview clock and its real progress.
///
/// `progress` is measured from the start instant the product used, never a constant: a running
/// preview begins near zero and advances, and a settled one reads zero. The old accessor returned
/// `1.0` for every running preview, so the scenario could not tell a moving swatch from a stuck
/// clock (#149).
pub fn qa_preview_state() -> Option<PreviewState> {
    let controller =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))?;
    let started = controller.ivars().preview_started.get();
    let progress = started.map_or(0.0, |started| {
        preview_progress(
            started.elapsed().as_secs_f64(),
            controller.ivars().preview_duration.get(),
        )
    });
    Some(PreviewState {
        running: started.is_some(),
        progress,
        runs: controller.ivars().preview_runs.get(),
    })
}

pub fn qa_is_dark() -> bool {
    theme::is_dark()
}

/// QA-only: put the sidebar table back in the keyboard loop.
pub fn qa_focus_sidebar_table() {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        let table = controller
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.table.clone());
        if let Some(table) = table
            && let Some(window) = table.window()
        {
            let _ = window.makeFirstResponder(Some(&table));
        }
    }
}

/// QA-only: walk the live key loop and report every stop AppKit actually accepted as first
/// responder.
///
/// Following `nextKeyView` links alone made the keyboard scenario list ids that AppKit may
/// refuse to focus (#149, REG-068's claim). Each stop is now handed to
/// `makeFirstResponder:`, and a refusal is recorded as `<id>!refused` so the scenario's id
/// assertions fail with the refusal in the list. The sidebar table is the loop's start and end.
pub fn qa_walk_key_loop() -> Vec<String> {
    let Some(controller) =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))
    else {
        return Vec::new();
    };
    let (window, table) = {
        let guard = controller.ivars().ui.borrow();
        let Some(ui) = guard.as_ref() else {
            return Vec::new();
        };
        (ui.window.clone(), ui.table.clone())
    };
    if !window.makeFirstResponder(Some(&table)) {
        return Vec::new();
    }
    // SAFETY: The table is live; nextKeyView is a normal AppKit query.
    let mut current = unsafe { table.nextKeyView() };
    let mut seen = Vec::new();
    for _ in 0..32 {
        let Some(view) = current else {
            break;
        };
        let id = view
            .identifier()
            .map(|id| id.to_string())
            .filter(|id| !id.is_empty());
        if std::ptr::eq(
            Retained::as_ptr(&view) as *const NSView,
            Retained::as_ptr(&table) as *const NSView,
        ) {
            if table.acceptsFirstResponder() && window.makeFirstResponder(Some(&table)) {
                seen.push(String::from("sidebar"));
            } else {
                seen.push(String::from("sidebar!refused"));
            }
            break;
        }
        let accepted = view.acceptsFirstResponder() && window.makeFirstResponder(Some(&view));
        let label = id.unwrap_or_else(|| {
            AnyObject::class(&view)
                .name()
                .to_string_lossy()
                .into_owned()
        });
        if accepted {
            seen.push(label);
        } else {
            seen.push(format!("{label}!refused"));
        }
        // SAFETY: The view is live; nextKeyView is a normal AppKit query.
        current = unsafe { view.nextKeyView() };
    }
    seen
}

/// QA-only: advance the key-view loop once and return the focused identifier/class.
/// QA-only: the identifier of the table's explicit next key view.
pub fn qa_table_next_key_view() -> Option<String> {
    let controller =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))?;
    let guard = controller.ivars().ui.borrow();
    let table = guard.as_ref()?.table.clone();
    // SAFETY: The table is live; nextKeyView is a normal AppKit query.
    let next = unsafe { table.nextKeyView() }?;
    if let Some(id) = next.identifier() {
        let id = id.to_string();
        if !id.is_empty() {
            return Some(id);
        }
    }
    let class = objc2::runtime::AnyObject::class(&next);
    Some(class.name().to_string_lossy().into_owned())
}

pub fn qa_select_next_key_view() -> Option<String> {
    let controller =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))?;
    let window = controller
        .ivars()
        .ui
        .borrow()
        .as_ref()
        .map(|ui| ui.window.clone())?;
    window.selectNextKeyView(None);
    let responder = window.firstResponder()?;
    // SAFETY: The responder is live and the class query is read-only.
    let is_view: bool =
        unsafe { msg_send![&*responder, isKindOfClass: objc2_app_kit::NSView::class()] };
    if is_view {
        // SAFETY: `is_view` proved the responder's dynamic type is NSView.
        let view: &NSView = unsafe { &*(Retained::as_ptr(&responder) as *const NSView) };
        if let Some(id) = view.identifier() {
            let id = id.to_string();
            if !id.is_empty() {
                return Some(id);
            }
        }
        let class = objc2::runtime::AnyObject::class(view as &objc2::runtime::AnyObject);
        return Some(class.name().to_string_lossy().into_owned());
    }
    Some(String::from("non-view responder"))
}

pub fn qa_selected_row() -> Option<usize> {
    let controller =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))?;
    let guard = controller.ivars().ui.borrow();
    let ui = guard.as_ref()?;
    let row = ui.table.selectedRow();
    (row >= 0).then_some(row as usize)
}

/// QA-only: capture the window from the real screen (CGWindowListCreateImage), with no
/// displayIfNeeded/cacheDisplay. Used by the live sidebar test so missing invalidation cannot
/// hide behind a forced redraw.
pub fn qa_capture_screen(path: &str) -> bool {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    controller.is_some_and(|controller| controller.qa_capture_screen(path))
}

pub fn qa_frame() -> Option<(f64, f64, f64, f64, f64, f64)> {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    controller.and_then(|controller| controller.qa_frame())
}

pub fn qa_capture(path: &str) -> bool {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    controller.is_some_and(|controller| controller.qa_capture(path))
}

/// QA-only: capture our own window by id (hidden-safe, no forced redraw).
// REG-184: see docs/regressions.md
pub fn qa_capture_own(path: &str) -> bool {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    controller.is_some_and(|controller| controller.qa_capture_own(path))
}

/// QA-only: open the real display popup menu, capture the menu window, then dismiss it.
pub fn qa_open_display_menu_and_capture(path: &str) -> bool {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    controller.is_some_and(|controller| controller.qa_open_display_menu_and_capture(path))
}

fn is_same_or_descendant(view: &NSView, ancestor: &NSView) -> bool {
    // SAFETY: `view` is a live borrowed NSView; `retain` returns a +1 owned reference.
    let mut cursor = unsafe { Retained::retain(view as *const NSView as *mut NSView) };
    while let Some(node) = cursor {
        if std::ptr::eq(&*node, ancestor) {
            return true;
        }
        // SAFETY: `node` is live and `superview` returns a +1 retained superview.
        cursor = unsafe { node.superview() };
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn collect_page_controls(
    page: &NSView,
    content: &NSView,
    window: &NSWindow,
    visible: NSRect,
    pane: usize,
    ordinal: &mut usize,
    text: &mut String,
) {
    for sub in page.subviews().iter() {
        // SAFETY: every view is live in this window; class checks are ordinary reads.
        let is_control: bool = unsafe { msg_send![&*sub, isKindOfClass: NSControl::class()] };
        // SAFETY: `sub` is live; `isKindOfClass:` is an ordinary read.
        let is_text: bool = unsafe { msg_send![&*sub, isKindOfClass: NSTextField::class()] };
        // SAFETY: `sub` is live; `isKindOfClass:` is an ordinary read.
        let is_image: bool = unsafe { msg_send![&*sub, isKindOfClass: NSImageView::class()] };
        // `isEnabled` is only on NSControl; ask it after the class check.
        // SAFETY: `sub` is live and is an NSControl, which implements `isEnabled`.
        let enabled: bool = is_control && unsafe { msg_send![&*sub, isEnabled] };
        if is_control && !is_text && !is_image && enabled && !sub.isHiddenOrHasHiddenAncestor() {
            let bounds = sub.bounds();
            if bounds.size.width >= 4.0 && bounds.size.height >= 4.0 {
                // Stable ordinal across scroll positions, so the union of the top and scrolled
                // snapshots maps each id to the same control.
                let id = *ordinal;
                *ordinal += 1;
                // SAFETY: the control is live; geometry reads only.
                let rect: NSRect = unsafe {
                    msg_send![&*sub, convertRect: bounds, toView: std::ptr::null::<NSView>()]
                };
                let screen = window.convertRectToScreen(rect);
                let point = NSPoint::new(
                    rect.origin.x + rect.size.width / 2.0,
                    rect.origin.y + rect.size.height / 2.0,
                );
                // Off-screen controls cannot be clicked without scrolling; the assertion is
                // about controls the user can actually reach in the current scroll position.
                let on_screen = point.x >= visible.origin.x + 2.0
                    && point.x <= visible.origin.x + visible.size.width - 2.0
                    && point.y >= visible.origin.y + 2.0
                    && point.y <= visible.origin.y + visible.size.height - 2.0;
                if on_screen {
                    let reach = content
                        .hitTest(point)
                        .is_some_and(|hit| is_same_or_descendant(&hit, &sub));
                    let class = objc2::runtime::AnyObject::class(&sub)
                        .name()
                        .to_string_lossy()
                        .into_owned();
                    text.push_str(&format!(
                        "ctl id=p{pane}-c{id} x={:.1} y={:.1} w={:.1} h={:.1} reach={} cls={class}\n",
                        screen.origin.x,
                        screen.origin.y,
                        screen.size.width,
                        screen.size.height,
                        u8::from(reach),
                    ));
                }
            }
        }
        collect_page_controls(&sub, content, window, visible, pane, ordinal, text);
    }
}

fn qa_find_view(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if let Some(identifier) = view.identifier()
        && identifier.to_string() == id
    {
        // SAFETY: The view is live in this window's hierarchy.
        return unsafe { Retained::retain(view as *const NSView as *mut NSView) };
    }
    for subview in view.subviews().iter() {
        if let Some(found) = qa_find_view(&subview, id) {
            return Some(found);
        }
    }
    None
}

/// QA-only: scroll a named control fully into view before a synthetic click.
pub fn qa_scroll_control_into_view(id: &str) -> bool {
    let Some(window) = gate_current_window() else {
        return false;
    };
    let Some(content) = window.contentView() else {
        return false;
    };
    let Some(control) = qa_find_view(&content, id) else {
        return false;
    };
    let bounds = control.bounds();
    // Pad the target so it does not land flush against the clip edge (hit testing at the very
    // bottom edge returned the clip view).
    let padded = objc2_foundation::NSRect::new(
        NSPoint::new(bounds.origin.x, bounds.origin.y - 60.0),
        NSSize::new(bounds.size.width, bounds.size.height + 120.0),
    );
    let scrolled = control.scrollRectToVisible(padded);
    if let Some(window) = control.window() {
        window.displayIfNeeded();
        if let Some(content) = window.contentView() {
            content.layoutSubtreeIfNeeded();
        }
    }
    scrolled
}

/// QA-only: invoke a button's action directly. The synthetic window-click path can miss a
/// button that is scrolled/padded in the page; the Preview target is the action's CA commit.
pub fn qa_perform_click(id: &str) -> bool {
    let Some(window) = gate_current_window() else {
        return false;
    };
    let Some(content) = window.contentView() else {
        return false;
    };
    let Some(control) = qa_find_view(&content, id) else {
        return false;
    };
    // Invoke the button's target/action directly. `performClick:` runs the button's synthetic
    // highlight loop (a 100 ms block here); the real mouse-up action path is what Preview uses.
    // SAFETY: `control` is live; `target` returns a retained id.
    let target: Option<Retained<AnyObject>> = unsafe { msg_send![&*control, target] };
    // SAFETY: `control` is live; `action` returns a selector value.
    let action: Option<objc2::runtime::Sel> = unsafe { msg_send![&*control, action] };
    let (Some(target), Some(action)) = (target, action) else {
        return false;
    };
    // SAFETY: the target is the live controller and the action is its previewChanged: selector.
    unsafe {
        let _: () = msg_send![&*target, performSelector: action, withObject: &*control];
    }
    true
}

/// QA-only: describe where a synthetic click on a named control would land.
pub fn qa_hit_test_control(id: &str) -> String {
    let Some(window) = gate_current_window() else {
        return String::from("no-window");
    };
    let Some(content) = window.contentView() else {
        return String::from("no-content");
    };
    let Some(control) = qa_find_view(&content, id) else {
        return format!("{id}: missing");
    };
    // The control's window rect is only meaningful after the scroll/layout pass from
    // qa_scroll_control_into_view has been applied.
    let hidden = std::env::var("GLANCE_VHIDDEN").ok().as_deref() == Some("1");
    if !hidden {
        window.displayIfNeeded();
    }
    content.layoutSubtreeIfNeeded();
    // SAFETY: the control is live; convertRect/bounds are ordinary geometry reads.
    let rect: objc2_foundation::NSRect = unsafe {
        msg_send![&*control, convertRect: control.bounds(), toView: std::ptr::null::<objc2_app_kit::NSView>()]
    };
    let point = NSPoint::new(
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    );
    let hit = content
        .hitTest(point)
        .map(|view| {
            objc2::runtime::AnyObject::class(&view)
                .name()
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| String::from("nil"));
    let hidden = control.isHidden();
    let alpha = control.alphaValue();
    format!(
        "{id}: rect=({:.1},{:.1},{:.1},{:.1}) point=({:.1},{:.1}) hit={hit} hidden={hidden} alpha={alpha:.2}",
        rect.origin.x, rect.origin.y, rect.size.width, rect.size.height, point.x, point.y
    )
}

fn qa_click_point(window: &objc2_app_kit::NSWindow, point: NSPoint) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let event = |kind| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            point,
            NSEventModifierFlags::empty(),
            objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            1,
            1,
            1.0,
        )
    };
    let Some(up) = event(NSEventType::LeftMouseUp) else {
        return false;
    };
    app.postEvent_atStart(&up, false);
    let Some(down) = event(NSEventType::LeftMouseDown) else {
        return false;
    };
    app.sendEvent(&down);
    true
}

/// Performs one randomized real-window action; returns `(controls, pane_switches)`.
#[allow(dead_code)]
fn qa_stress_action(window: &objc2_app_kit::NSWindow, seed: &mut u64) -> (u64, u64) {
    let mut next = || {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    };
    let ids = [
        "display",
        "auto-switch",
        "fullscreen",
        "hover-dec",
        "hover-inc",
        "hover-slider",
        "dormant-timeout",
        "motion-speed",
        "motion-preview",
        "exclude-capture",
        "menu-bar-icon",
        "trim-park",
        "refresh-memory",
    ];
    let only = std::env::var("GLANCE_SETTINGS_SOAK_ONLY").ok();
    if only.as_deref() == Some("panes") {
        let row = usize::try_from(next() % 3).unwrap_or(0);
        if let Some(rect) = qa_sidebar_row_rect(row) {
            let _ = qa_click_point(
                window,
                NSPoint::new(
                    rect.origin.x + rect.size.width / 2.0,
                    rect.origin.y + rect.size.height / 2.0,
                ),
            );
            return (0, 1);
        }
        return (0, 0);
    }
    if let Some(id) = only.as_deref().and_then(|value| value.strip_prefix("id:")) {
        if let Some(content) = window.contentView()
            && let Some(view) = qa_find_view(&content, id)
        {
            // SAFETY: The view is live in this window's view hierarchy.
            let rect: NSRect = unsafe {
                msg_send![&*view, convertRect: view.bounds(), toView: std::ptr::null::<NSView>()]
            };
            let _ = qa_click_point(
                window,
                NSPoint::new(
                    rect.origin.x + rect.size.width / 2.0,
                    rect.origin.y + rect.size.height / 2.0,
                ),
            );
            return (1, 0);
        }
        return (0, 0);
    }
    match next() % 10 {
        0 | 1 => {
            let row = usize::try_from(next() % 3).unwrap_or(0);
            if let Some(rect) = qa_sidebar_row_rect(row) {
                let _ = qa_click_point(
                    window,
                    NSPoint::new(
                        rect.origin.x + rect.size.width / 2.0,
                        rect.origin.y + rect.size.height / 2.0,
                    ),
                );
                return (0, 1);
            }
        }
        2 => {
            qa_scroll(next() % 2 == 0);
        }
        _ => {
            let id = ids[usize::try_from(next()).unwrap_or(0) % ids.len()];
            if let Some(content) = window.contentView()
                && let Some(view) = qa_find_view(&content, id)
            {
                // SAFETY: The view is live in this window's view hierarchy.
                let rect: NSRect = unsafe {
                    msg_send![&*view, convertRect: view.bounds(), toView: std::ptr::null::<NSView>()]
                };
                if rect.origin.y >= 0.0 && rect.origin.y + rect.size.height <= 500.0 {
                    let _ = qa_click_point(
                        window,
                        NSPoint::new(
                            rect.origin.x + rect.size.width / 2.0,
                            rect.origin.y + rect.size.height / 2.0,
                        ),
                    );
                    return (1, 0);
                }
            }
        }
    }
    (0, 0)
}

/// QA-only: start the timer-driven stress driver on the live Settings window. Returns false
/// when no window is open. Completion is reported through [`qa_stress_wait`].
pub fn qa_stress_start(seconds: f64) -> bool {
    let Some(controller) =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))
    else {
        return false;
    };
    let report = Arc::new(QaStressReport::new());
    let now = Instant::now();
    *controller.ivars().stress.borrow_mut() = Some(QaStressState {
        deadline: now + Duration::from_secs_f64(seconds.max(1.0)),
        seed: 0x2545_f491_4f6c_dd1d,
        last_sample: now,
        report: Arc::clone(&report),
    });
    if let Ok(mut slot) = QA_STRESS_REPORT.lock() {
        *slot = Some(report);
    }
    if let Some(timer) = controller.ivars().stress_timer.borrow_mut().take() {
        views::timer_invalidate(&timer);
    }
    // SAFETY: The target is this live controller and the selector is an `@objc` method.
    let timer = unsafe {
        NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
            0.02,
            &controller,
            sel!(qaStressTick:),
            None,
            true,
        )
    };
    // SAFETY: `timer` is live and the common run-loop mode is a valid AppKit mode.
    unsafe {
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
    *controller.ivars().stress_timer.borrow_mut() = Some(timer);
    true
}

/// QA-only: wait (without touching AppKit) until the timer-driven segment completes.
pub fn qa_stress_wait(timeout_secs: f64) -> Option<(u64, u64, u64, f64, f64)> {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout_secs.max(1.0));
    loop {
        let report = QA_STRESS_REPORT.lock().ok().and_then(|slot| slot.clone());
        if let Some(report) = report
            && report.done.load(Ordering::Relaxed)
        {
            return Some(report.snapshot());
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[allow(dead_code)]
fn current_mb() -> f64 {
    crate::memory::current_process_metrics().map_or(0.0, |metrics| {
        metrics.phys_footprint_bytes as f64 / (1024.0 * 1024.0)
    })
}

pub fn qa_spin(seconds: f64) {
    use objc2_foundation::{NSDate, NSRunLoop};
    let date = NSDate::dateWithTimeIntervalSinceNow(seconds);
    NSRunLoop::currentRunLoop().runUntilDate(&date);
}
