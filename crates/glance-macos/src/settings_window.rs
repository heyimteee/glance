//! Native AppKit Settings window for Glance.
//!
//! The window is created lazily on the main thread, rendered through AppKit/WindowServer (no
//! Metal device and no Rune view), and torn down on close so every view, observer and timer is
//! released. [`glance_core::settings::SettingsSession`] remains the only state/action bridge.

// REG-072, REG-076: see docs/regressions.md
pub mod ca_trace;
pub mod gate;
mod pages;
pub mod session_log;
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
    NSControlTextEditingDelegate, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType,
    NSImageView, NSLayoutConstraintOrientation, NSLayoutYAxisAnchor, NSMenu, NSRunningApplication,
    NSScreen, NSScrollView, NSTableView, NSTableViewDataSource, NSTableViewDelegate,
    NSTableViewSelectionHighlightStyle, NSTableViewStyle, NSTextField,
    NSUserInterfaceItemIdentification, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWorkspace,
};
use objc2_foundation::{
    NSIndexSet, NSNotification, NSNotificationCenter, NSRunLoop, NSRunLoopCommonModes, NSString,
    NSTimer, NSURL,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CATransaction;

use glance_core::calendar::CalendarAuthStatus;
use glance_core::config::{AppConfig, FullscreenAutoHide};
use glance_core::display::DisplayGeometry;
use glance_core::machine::NotchPhase;
use glance_core::media_adapter::MediaHelperInfo;
use glance_core::platform::SettingsTab;
use glance_core::settings::{
    APP_VERSION_LABEL, SettingsActionSink, SettingsLightSampler, SettingsSession,
    SettingsTelemetrySampler, TelemetryPlan, display_selection, memory_presentation,
    motion_presentation, tab_from_index, tab_index,
};
use glance_core::telemetry::phase_label;

use crate::focus;
use theme::RgbColor;

const SIDEBAR_WIDTH: f64 = 222.0;
const WINDOW_MIN_W: f64 = 720.0;
const WINDOW_MIN_H: f64 = 500.0;
const WINDOW_MAX: f64 = 2000.0;

/// Cards above the fold made display-ready before a switch. Lower cards are unhidden after the
/// pre-display scroll is hidden and draw lazily when scrolled into view.
const PREDISPLAY_CARDS: usize = 4;
const PREDISPLAY_MEMORY_CARDS: usize = 6;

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
    /// Any real key/mouse-down while pre-displaying pauses the idle driver.
    static PREDISPLAY_INPUT: Cell<bool> = const { Cell::new(false) };
    static PREDISPLAY_MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

/// Process-wide harness placement switch: all harness threads share it, not a thread-local.
static BOTTOM_LEFT: AtomicBool = AtomicBool::new(false);

/// QA-only: place harness-opened Settings windows at the screen's bottom-left visible corner.
/// This is never enabled by product code; tests and soak harnesses call it explicitly.
pub fn qa_set_bottom_left(enabled: bool) {
    BOTTOM_LEFT.store(enabled, Ordering::Relaxed);
}

/// True when a test/gate/soak/live harness is driving this process.
///
/// Every harness path parks Settings at the screen's bottom-left so the user's desktop is never
/// covered. The explicit [`qa_set_bottom_left`] switch and the harness environment variables are
/// Opt-out performance switches used by the Mac A/B gate runs. Unset/1 = the measured fix;
/// 0 restores the pre-fix path for one run.
fn perf_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|value| value != "0")
        .unwrap_or(true)
}

/// the same rule: product runs match neither.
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

/// The frame origin Settings uses when it opens. Computed once, before the window is ordered
/// front: no `center()`, no autosave, no post-show `setFrame`.
fn initial_settings_origin(mtm: MainThreadMarker, size: NSSize) -> NSPoint {
    // Harness-only placement: dynamic away-tier free-region selection. Never used by product.
    if let Ok(value) = std::env::var("GLANCE_SETTINGS_ORIGIN") {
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

/// Float only while the panel is key: it must not be occluded on open, but it must not float
/// over other apps after the user clicks elsewhere either.
fn apply_panel_level(window: &NSWindow, key: bool) {
    if activation_mode() != ActivationMode::NonactivatingPanel {
        return;
    }
    let level = if key {
        objc2_app_kit::NSFloatingWindowLevel
    } else {
        objc2_app_kit::NSNormalWindowLevel
    };
    window.setLevel(level);
    session_log::log(&format!("level={}", level));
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
    page_scroll: Retained<NSScrollView>,
    pages: [Option<Retained<NSView>>; 3],
    scrolls: [Option<Retained<NSScrollView>>; 3],
    pane: usize,
    predisplayed: [bool; 3],
    predisplay_in_flight: Option<usize>,
    predisplay_cards: usize,
    pane_layout: Vec<usize>,
    pane_cards_laid_out: [usize; 3],
    pane_laid_out: [bool; 3],
    pane_layout_scheduled: bool,
    general: Option<pages::GeneralPane>,
    media: Option<pages::MediaPane>,
    memory: Option<pages::MemoryPane>,
    focus_chains: [Vec<Retained<NSView>>; 3],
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
    SidebarTable,
    TableRows,
    TableLayout,
    SidebarFooter,
    SidebarLayout,
    SidebarLayoutTail,
    Detail,
    Ui,
    InitialPane,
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
            Self::SidebarTable => "sidebar_table",
            Self::TableRows => "table_rows",
            Self::TableLayout => "table_layout",
            Self::SidebarFooter => "sidebar_footer",
            Self::SidebarLayout => "sidebar_layout",
            Self::SidebarLayoutTail => "sidebar_layout_tail",
            Self::Detail => "detail",
            Self::Ui => "ui",
            Self::InitialPane => "initial_pane",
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
    page_scroll: Option<Retained<NSScrollView>>,
    footer_phase: Option<Retained<views::ThemedLabel>>,
    footer_dot: Option<Retained<NSBox>>,
}

/// Live native Settings controllers. The gate asserts this returns to zero after a close.
static LIVE_CONTROLLERS: AtomicU64 = AtomicU64::new(0);

/// Number of native Settings controllers currently allocated.
pub fn live_controllers() -> u64 {
    LIVE_CONTROLLERS.load(Ordering::Relaxed)
}

struct ControllerIvars {
    id: u64,
    qa_force_active: Cell<bool>,
    qa_menu: RefCell<Option<Retained<NSMenu>>>,
    qa_menu_path: RefCell<Option<String>>,
    status: SettingsWindowStatus,
    session: RefCell<SettingsSession>,
    ui: RefCell<Option<Ui>>,
    on_close: RefCell<Option<CloseHandler>>,
    on_focus_change: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    on_recheck_calendar: RefCell<Option<Arc<dyn Fn() + Send + Sync>>>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    preview_timer: RefCell<Option<Retained<NSTimer>>>,
    clock: Instant,
    reduced_motion: Cell<bool>,
    suppress_selection: Cell<bool>,
    first_show: Cell<bool>,
    initial_pane: Cell<usize>,
    activation_done: Cell<bool>,
    last_memory_presentation: RefCell<Option<glance_core::settings::MemoryPresentation>>,
    build: RefCell<Option<BuildState>>,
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
    preview_rekey_timer: RefCell<Option<Retained<NSTimer>>>,
    skip_memory_update_once: Cell<bool>,
    pending_switch: Cell<usize>,
    first_switch_done: Cell<bool>,
    memory_sixth_pending: Cell<bool>,
    memory_sixth_done: Cell<bool>,
    deferred_media_recheck_pending: Cell<bool>,
    memory_refresh_timer: RefCell<Option<Retained<NSTimer>>>,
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
            session_log::log("key_window=1");
            // Settings is frontmost-modal again: hover must yield behind it. The machine treats
            // this exactly like the initial open (idempotent while already suspended).
            if let Some(on_focus_change) = self.ivars().on_focus_change.as_ref() {
                on_focus_change(true);
            }
            if real_input()
                && let Some(window) = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone())
                && let Some(first) = window.firstResponder()
            {
                session_log::log(&format!(
                    "real_focus first={}",
                    objc2::runtime::AnyObject::class(&first)
                        .name()
                        .to_string_lossy()
                ));
            }
            if let Some(window) = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone()) {
                apply_panel_level(&window, true);
            }
            self.window_became_key();
            });
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("window_did_resign_key", || {
                session_log::log("key_window=0");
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
            session_log::log(&format!(
                "sidebar row={row} suppress={} key={key}",
                self.ivars().suppress_selection.get()
            ));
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
            let policy = match sender.selectedSegment() {
                0 => FullscreenAutoHide::Never,
                1 => FullscreenAutoHide::NowPlayingOnly,
                _ => FullscreenAutoHide::AnyApp,
            };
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
            let raw = sender.doubleValue().clamp(0.0, 600.0);
            let snapped = ((raw / 50.0).round() * 50.0).clamp(0.0, 600.0) as u64;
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
            self.nudge_hover(-50.0);
            });
        }

        #[unsafe(method(hoverInc:))]
        fn hover_inc(&self, _sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("hover_inc", || {
            self.nudge_hover(50.0);
            });
        }

        #[unsafe(method(dormantChanged:))]
        fn dormant_changed(&self, sender: &objc2_app_kit::NSPopUpButton) {
            crate::objc_guard::guarded_void("dormant_changed", || {
            let index = usize::try_from(sender.indexOfSelectedItem()).unwrap_or(2);
            let secs = glance_core::settings::DEEP_DORMANT_PRESETS_SECS
                .get(index)
                .copied()
                .unwrap_or(60);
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
            let tier = match sender.selectedSegment() {
                0 => glance_core::motion::MotionSpeedTier::Calm,
                2 => glance_core::motion::MotionSpeedTier::Snappy,
                _ => glance_core::motion::MotionSpeedTier::Balanced,
            };
            self.ivars()
                .session
                .borrow_mut()
                .set_motion_speed_tier(tier);
            self.refresh_after_change();
            });
        }

        #[unsafe(method(previewChanged:))]
        fn preview_changed(&self, _sender: &objc2_app_kit::NSButton) {
            crate::objc_guard::guarded_void("preview_changed", || {
            session_log::log("preview clicked");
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

        #[unsafe(method(prebuildNextPane:))]
        fn prebuild_next_pane(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("prebuild_next_pane", || {
                if !self.ivars().status.is_open() {
                    return;
                }
                gate::trace_mark("prebuild_begin");
                let initial = self.ivars().initial_pane.get();
                let order = [initial, (initial + 1) % 3, (initial + 2) % 3];
                let mut built = false;
                let mut built_index = 0usize;
                let build_start = Instant::now();
                for index in order {
                    let exists = self
                        .ivars()
                        .ui
                        .borrow()
                        .as_ref()
                        .is_some_and(|ui| ui.pages.get(index).is_some_and(Option::is_some));
                    if !exists {
                        built = self.ensure_page(index);
                        built_index = index;
                        if built {
                            PANE_PREBUILDS.fetch_add(1, Ordering::Relaxed);
                        }
                        break;
                    }
                }
                if built {
                    let us = build_start.elapsed().as_micros() as u64;
                    gate::note_build_stage("pane_build", us);
                    session_log::log(&format!(
                        "build phase=pane index={built_index} us={us}"
                    ));
                    let attach = self
                        .ivars()
                        .ui
                        .borrow()
                        .as_ref()
                        .is_some_and(|ui| ui.pane == usize::MAX);
                    if attach
                        && self
                            .ivars()
                            .ui
                            .borrow()
                            .as_ref()
                            .is_some_and(|ui| ui.pane_laid_out[built_index])
                    {
                        self.attach_page(built_index);
                        self.install_focus_chain(built_index);
                        if real_input() {
                            write_real_input_targets();
                        }
                    }
                }
                gate::trace_mark("prebuild_end");
                if built {
self.schedule_selector_after(sel!(prebuildNextPane:), 20);
                } else {
                    // Every pane exists; make each one display-ready while it is still in an
                    // idle turn, so the first switch to it is a z-order change, not a first
                    // layout/CA commit on the user's click.
                    session_log::log("prebuild done; scheduling predisplay");
                    // SAFETY: `self` is the live controller; the selector is its own
                    // predisplay method and the null object is a valid `withObject:` argument.
                    let _: () = unsafe {
                        msg_send![
                            self,
                            performSelector: sel!(predisplayNextPane:),
                            withObject: std::ptr::null_mut::<AnyObject>(),
                            afterDelay: 0.02
                        ]
                    };
                }
            });
        }

        #[unsafe(method(advanceBuild:))]
        fn advance_build_timer(&self, _sender: Option<&AnyObject>) {
            // Runs from an AppKit performSelector timer: a panic here must never unwind across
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
                if !self.ivars().status.is_open() {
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
                    let started = Instant::now();
                    window.makeKeyWindow();
                    let us = started.elapsed().as_micros() as u64;
                    gate::note_build_stage("make_key", us);
                    gate::trace_mark("make_key_done");
                    // Activation is a WindowServer round-trip after the window is already
                    // visible; it is a measured, accepted step (<=8 ms), not part of the
                    // interaction gap window.
                    gate::reset_tick_window_if_armed();
                }
            });
        }

        #[unsafe(method(layoutNextPane:))]
        fn layout_next_pane(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("layout_next_pane", || {
                if !self.ivars().status.is_open() {
                    // The pre-show initial pane is laid out explicitly, but its ensure_page
                    // still armed this queue. Clear the arm so the post-show panes schedule a
                    // fresh chain; otherwise the flag stays stuck and no pane is ever laid out
                    // or pre-displayed.
                    if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
                        ui.pane_layout_scheduled = false;
                    }
                    return;
                }
                let front = self
                    .ivars()
                    .ui
                    .borrow()
                    .as_ref()
                    .and_then(|ui| ui.pane_layout.first().copied());
                let Some(index) = front else {
                    if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
                        ui.pane_layout_scheduled = false;
                    }
                    return;
                };
                let (scroll, card, card_count) = {
                    let ui = self.ivars().ui.borrow();
                    let Some(ui) = ui.as_ref() else {
                        return;
                    };
                    let Some(scroll) = ui.scrolls[index].clone() else {
                        return;
                    };
                    let card = ui.pane_cards_laid_out[index];
                    let card_count = ui
                        .pages[index]
                        .as_ref()
                        .and_then(|view| view.subviews().iter().next())
                        .and_then(|column| column.subviews().iter().next())
                        .map(|stack| stack.subviews().len())
                        .unwrap_or(0);
                    (scroll, card, card_count)
                };
                let selected = card < card_count;
                if selected {
                    let start = Instant::now();
                    let card_view = {
                        let ui = self.ivars().ui.borrow();
                        let Some(ui) = ui.as_ref() else {
                            return;
                        };
                        ui.pages[index]
                            .as_ref()
                            .and_then(|view| view.subviews().iter().next())
                            .and_then(|column| column.subviews().iter().next())
                            .and_then(|stack| {
                                stack.subviews().iter().nth(card)
                            })
                    };
                    if let Some(card_view) = card_view {
                        card_view.layoutSubtreeIfNeeded();
                    }
                    let us = start.elapsed().as_micros() as u64;
                    gate::note_build_stage("pane_layout", us);
                    session_log::log(&format!(
                        "pane layout index={index} card={card} us={us}"
                    ));
                    if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
                        ui.pane_cards_laid_out[index] = card + 1;
                    }
                } else {
                    let start = Instant::now();
                    let page = self
                        .ivars()
                        .ui
                        .borrow()
                        .as_ref()
                        .and_then(|ui| ui.pages[index].clone());
                    if let Some(page) = page {
                        page.layoutSubtreeIfNeeded();
                    }
                    let doc_us = start.elapsed().as_micros() as u64;
                    gate::note_build_stage("pane_doc", doc_us);
                    let settle_start = Instant::now();
                    scroll.layoutSubtreeIfNeeded();
                    let us = settle_start.elapsed().as_micros() as u64;
                    gate::note_build_stage("pane_settle", us);
                    session_log::log(&format!(
                        "pane settle index={index} doc_us={doc_us} scroll_us={us}"
                    ));
                    if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
                        ui.pane_laid_out[index] = true;
                        ui.pane_layout.remove(0);
                        if ui.pane_layout.is_empty() {
                            ui.pane_layout_scheduled = false;
                        }
                    }
                    let attach_now = index == self.ivars().initial_pane.get()
                        && self
                            .ivars()
                            .ui
                            .borrow()
                            .as_ref()
                            .is_some_and(|ui| ui.pane == usize::MAX);
                    if attach_now {
                        self.attach_page(index);
                        self.install_focus_chain(index);
                        if real_input() {
                            write_real_input_targets();
                        }
                    }
                }
                let has_more = self
                    .ivars()
                    .ui
                    .borrow()
                    .as_ref()
                    .is_some_and(|ui| !ui.pane_layout.is_empty());
                if has_more {
self.schedule_selector_after(sel!(layoutNextPane:), 5);
                } else if let Some(ui) = self.ivars().ui.borrow().as_ref()
                    && ui.pane_layout_scheduled
                {
                } else {
                    // All panes are laid out; make them display-ready next.
                    // SAFETY: `self` is the live controller; the selector is its own
                    // predisplay method and the null object is a valid `withObject:` argument.
                    let _: () = unsafe {
                        msg_send![
                            self,
                            performSelector: sel!(predisplayNextPane:),
                            withObject: std::ptr::null_mut::<AnyObject>(),
                            afterDelay: 0.02
                        ]
                    };
                }
            });
        }

        #[unsafe(method(predisplayNextPane:))]
        fn predisplay_next_pane(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("predisplay_next_pane", || {
                if !self.ivars().status.is_open() {
                    return;
                }
                if perf_flag("GLANCE_PERF_PREDISPLAY_YIELD") && PREDISPLAY_INPUT.replace(false) {
                    self.schedule_selector_after(sel!(predisplayNextPane:), 32);
                    return;
                }
                gate::trace_mark("predisplay_begin");
                let (index, scroll, current) = {
                    let ui = self.ivars().ui.borrow();
                    let Some(ui) = ui.as_ref() else {
                        return;
                    };
                    let target = (0..3).find(|&index| {
                        index != ui.pane
                            && ui.pane_laid_out[index]
                            && !ui.predisplayed[index]
                            && ui.scrolls[index].is_some()
                    });
                    let Some(index) = target else {
                        let states: Vec<String> = (0..3)
                            .map(|i| {
                                format!(
                                    "{i}:page={} laid={} pre={} scroll={}",
                                    ui.pages[i].is_some(),
                                    ui.pane_laid_out[i],
                                    ui.predisplayed[i],
                                    ui.scrolls[i].is_some()
                                )
                            })
                            .collect();
                        session_log::log(&format!(
                            "predisplay done pane={} states=[{}]",
                            ui.pane,
                            states.join(" ")
                        ));
                        gate::trace_mark("predisplay_done");
                        return;
                    };
                    gate::trace_mark("predisplay_setup_begin");
                    self.install_predisplay_monitor();
                    let Some(scroll) = ui.scrolls[index].clone() else {
                        return;
                    };
                    (index, scroll, ui.page_scroll.clone())
                };
                // Leave the pane visible behind the active one for one display turn so AppKit
                // actually draws and commits its text/layers. The active scroll covers the same
                // rect and stays above it, so nothing flashes and hit testing still lands on
                // the visible pane.
                {
                    let mut guard = self.ivars().ui.borrow_mut();
                    let Some(ui) = guard.as_mut() else {
                        return;
                    };
                    // No cover: the pre-display cards are hidden (and drawn at alpha 0), so the
                    // active pane's gaps cannot show them. The scroll stays below the active pane.
                    let _ = &scroll;
                    let _ = &current;
                    ui.predisplay_in_flight = Some(index);
                    gate::trace_mark("predisplay_setup_attached");
                }
                scroll.setHidden(false);
                gate::trace_mark("predisplay_scroll_shown");
                if index == 2 {
                    let started = Instant::now();
                    self.prewarm_memory_values();
                    gate::note_build_stage(
                        "memory_prewarm",
                        started.elapsed().as_micros() as u64,
                    );
                }
                // Draw one card per run-loop turn. Unhiding the whole pane made the window
                // draw all of its first-use text and layers in one 66 ms turn.
                if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
                    if let Some(page) = ui.pages[index].as_ref()
                        && let Some(column) = page.subviews().iter().next()
                        && let Some(stack) = column.subviews().iter().next()
                    {
                        for card in stack.subviews().iter() {
                            card.setHidden(true);
                        }
                    }
                    ui.predisplay_cards = 0;
                }
                gate::trace_mark("predisplay_cards_hidden");
                session_log::log(&format!("predisplay index={index} shown"));
                gate::trace_mark("predisplay_shown");
self.schedule_selector_after(sel!(predisplayCard:), 2);
            });
        }

        #[unsafe(method(predisplayCard:))]
        fn predisplay_card(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("predisplay_card", || {
                if !self.ivars().status.is_open() {
                    return;
                }
                if PREDISPLAY_INPUT.replace(false) {
                    // A real click/key arrived: stop this turn and resume the same card after
                    // the interaction has settled.
                    self.schedule_selector_after(sel!(predisplayCard:), 250);
                    return;
                }
                let (index, cursor, card, window, clip) = {
                    let ui = self.ivars().ui.borrow();
                    let Some(ui) = ui.as_ref() else {
                        return;
                    };
                    let Some(index) = ui.predisplay_in_flight else {
                        return;
                    };
                    let card = ui.pages[index]
                        .as_ref()
                        .and_then(|page| page.subviews().iter().next())
                        .and_then(|column| column.subviews().iter().next())
                        .and_then(|stack| stack.subviews().iter().nth(ui.predisplay_cards));
                    (
                        index,
                        ui.predisplay_cards,
                        card,
                        ui.window.clone(),
                        ui.scrolls[index]
                            .as_ref()
                            .map(|scroll| scroll.contentView()),
                    )
                };
                let Some(card) = card else {
                    // No card left; finish through the selector so the timer path is identical.
                    // SAFETY: schedules a selector defined on this live controller.
                    let _: () = unsafe {
                        msg_send![
                            self,
                            performSelector: sel!(predisplayFinish:),
                            withObject: std::ptr::null_mut::<AnyObject>(),
                            afterDelay: 0.0
                        ]
                    };
                    return;
                };
                if perf_flag("GLANCE_PERF_VISIBLE_CLIP")
                    && let Some(clip) = clip.as_ref()
                {
                    // SAFETY: the card and clip are live views in this window.
                    let rect: NSRect = unsafe {
                        msg_send![
                            &*card,
                            convertRect: card.bounds(),
                            toView: &**clip
                        ]
                    };
                    let visible = clip.bounds();
                    let intersects = rect.origin.x < visible.origin.x + visible.size.width
                        && rect.origin.x + rect.size.width > visible.origin.x
                        && rect.origin.y < visible.origin.y + visible.size.height
                        && rect.origin.y + rect.size.height > visible.origin.y;
                    if !intersects {
                        // Offscreen cards are drawn when the scroll first shows them; do not
                        // spend a pre-display turn or retain their layer now.
                        if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
                            ui.predisplay_cards = cursor + 1;
                        }
                        let limit = if index == 2 {
                            PREDISPLAY_MEMORY_CARDS
                        } else {
                            PREDISPLAY_CARDS
                        };
                        if cursor + 1 >= limit {
                            self.schedule_selector_after(sel!(predisplayFinish:), 2);
                        } else {
                            self.schedule_selector_after(sel!(predisplayCard:), 2);
                        }
                        return;
                    }
                }
                let start = Instant::now();
                card.setHidden(false);
                card.setAlphaValue(1.0);
                card.displayIfNeeded();
                if perf_flag("GLANCE_PERF_PREDISPLAY_YIELD") && PREDISPLAY_INPUT.replace(false) {
                    // The click is already queued; skip the window commit and retry this card
                    // after the interaction has been handled.
                    card.setAlphaValue(0.0);
                    card.setHidden(true);
                    self.schedule_selector_after(sel!(predisplayCard:), 32);
                    return;
                }
                // Consume the window's display pass per card, then commit its layers. Leaving
                // the pass to one final window flush made that turn 37-39 ms.
                window.displayIfNeeded();
                CATransaction::flush();
                // Keep the drawn card out of the compositor until the pane is switched in.
                card.setAlphaValue(0.0);
                let us = start.elapsed().as_micros() as u64;
                gate::note_build_stage("predisplay_card", us);
                session_log::log(&format!(
                    "predisplay index={index} card={cursor} us={us}"
                ));
                if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
                    ui.predisplay_cards = cursor + 1;
                }
                // Pre-display the top cards only. Lower cards are laid out and drawn on the
                // post-switch apply turn; drawing every card raised settled memory by ~2.5 MB
                // without helping the Media first switch.
                let defer_memory = perf_flag("GLANCE_PERF_DEFER_MEMORY6")
                    && index == 2
                    && !self.ivars().first_switch_done.get();
                let limit = if index == 2 {
                    if defer_memory {
                        PREDISPLAY_MEMORY_CARDS.saturating_sub(1)
                    } else {
                        PREDISPLAY_MEMORY_CARDS
                    }
                } else {
                    PREDISPLAY_CARDS
                };
                if cursor + 1 >= limit {
                    if defer_memory {
                        self.ivars().memory_sixth_pending.set(true);
                    }
                    self.schedule_selector_after(sel!(predisplayFinish:), 2);
                } else {
                    self.schedule_selector_after(sel!(predisplayCard:), 2);
                }
            });
        }

        #[unsafe(method(predisplayFinish:))]
        fn predisplay_finish(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("predisplay_finish", || {
                if !self.ivars().status.is_open() {
                    return;
                }
                let finished = {
                    let mut guard = self.ivars().ui.borrow_mut();
                    let Some(ui) = guard.as_mut() else {
                        return;
                    };
                    let index = ui.predisplay_in_flight.take();
                    if let Some(index) = index {
                        gate::trace_mark("finish_cards");
                        if let Some(scroll) = ui.scrolls[index].clone()
                            && index != ui.pane
                        {
                            gate::trace_mark("finish_hide_begin");
                            scroll.setHidden(true);
                            gate::trace_mark("finish_hide_done");
                        }
                        gate::trace_mark("finish_cover_begin");
                        gate::trace_mark("finish_cover_done");
                        ui.window.displayIfNeeded();
                        CATransaction::flush();
                        if let Some(page) = ui.pages[index].as_ref()
                            && let Some(column) = page.subviews().iter().next()
                            && let Some(stack) = column.subviews().iter().next()
                        {
                            for card in stack.subviews().iter() {
                                card.setHidden(false);
                                card.setAlphaValue(1.0);
                            }
                        }
                        gate::trace_mark("finish_flush_done");
                        ui.predisplayed[index] = true;
                    }
                    index
                };
                gate::trace_mark("predisplay_end");
                if finished.is_some() {
                    self.remove_predisplay_monitor();
self.schedule_selector_after(sel!(predisplayNextPane:), 20);
                }
            });
        }

        #[unsafe(method(deferredMediaRecheck:))]
        fn deferred_media_recheck(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("deferred_media_recheck", || {
                if !self.ivars().deferred_media_recheck_pending.replace(false) {
                    return;
                }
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
                if pane != 1 {
                    return;
                }
                if let Some(recheck) = self.ivars().on_recheck_calendar.borrow().as_ref() {
                    recheck();
                }
            });
        }

        #[unsafe(method(predisplayMemorySixth:))]
        fn predisplay_memory_sixth(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("predisplay_memory_sixth", || {
                if !self.ivars().status.is_open()
                    || self.ivars().memory_sixth_done.get()
                    || !self.ivars().first_switch_done.get()
                {
                    return;
                }
                if perf_flag("GLANCE_PERF_PREDISPLAY_YIELD") && PREDISPLAY_INPUT.replace(false) {
                    self.schedule_selector_after(sel!(predisplayMemorySixth:), 120);
                    return;
                }
                let (active, scroll, card, window, clip) = {
                    let ui = self.ivars().ui.borrow();
                    let Some(ui) = ui.as_ref() else {
                        return;
                    };
                    let Some(page) = ui.pages[2].as_ref() else {
                        return;
                    };
                    let card = page
                        .subviews()
                        .iter()
                        .next()
                        .and_then(|column| column.subviews().iter().next())
                        .and_then(|stack| stack.subviews().iter().nth(PREDISPLAY_MEMORY_CARDS - 1));
                    let scroll = ui.scrolls[2].clone();
                    (
                        ui.pane == 2,
                        scroll.clone(),
                        card,
                        ui.window.clone(),
                        scroll.as_ref().map(|scroll| scroll.contentView()),
                    )
                };
                let Some(card) = card else {
                    self.ivars().memory_sixth_done.set(true);
                    self.ivars().memory_sixth_pending.set(false);
                    return;
                };
                if perf_flag("GLANCE_PERF_VISIBLE_CLIP")
                    && let Some(clip) = clip.as_ref()
                {
                    // SAFETY: the card and clip are live views in this window.
                    let rect: NSRect = unsafe {
                        msg_send![
                            &*card,
                            convertRect: card.bounds(),
                            toView: &**clip
                        ]
                    };
                    let visible = clip.bounds();
                    let intersects = rect.origin.x < visible.origin.x + visible.size.width
                        && rect.origin.x + rect.size.width > visible.origin.x
                        && rect.origin.y < visible.origin.y + visible.size.height
                        && rect.origin.y + rect.size.height > visible.origin.y;
                    if !intersects {
                        self.ivars().memory_sixth_done.set(true);
                        self.ivars().memory_sixth_pending.set(false);
                        return;
                    }
                }
                if let Some(scroll) = scroll.as_ref()
                    && !active
                {
                    scroll.setHidden(false);
                }
                let started = Instant::now();
                card.setHidden(false);
                card.setAlphaValue(1.0);
                card.displayIfNeeded();
                window.displayIfNeeded();
                CATransaction::flush();
                if let Some(scroll) = scroll.as_ref()
                    && !active
                {
                    scroll.setHidden(true);
                }
                self.ivars().memory_sixth_done.set(true);
                self.ivars().memory_sixth_pending.set(false);
                session_log::log(&format!(
                    "predisplay_memory_sixth active={active} us={}",
                    started.elapsed().as_micros()
                ));
            });
        }

        #[unsafe(method(menuTrackingEnded:))]
        fn menu_tracking_ended(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("menu_tracking_ended", || {
                self.activate_after_menu();
            });
        }

        #[unsafe(method(timerFired:))]
        fn timer_fired(&self, _timer: &NSTimer) {
            crate::objc_guard::guarded_void("timer_fired", || {
            *self.ivars().timer.borrow_mut() = None;
            let now = self.now();
            let active = self.window_is_active();
            let plan = self
                .ivars()
                .session
                .borrow_mut()
                .telemetry_due(now, active);
            if let Some(plan) = plan {
                gate::trace_mark("telemetry_timer");
                self.request_telemetry(plan);
            }
            self.restore_park_feedback_if_due(now);
            // The telemetry response applies values and updates only the Memory pane, and only
            // when its formatted presentation changed. This timer must not re-apply the whole
            // window: an unchanged sample has to cost nothing on the main thread.
            self.schedule_timer();
            });
        }

        #[unsafe(method(qaMenuCaptureTimer:))]
        fn qa_menu_capture_timer(&self, _timer: &NSTimer) {
            crate::objc_guard::guarded_void("qa_menu_capture_timer", || {
            self.finish_menu_capture();
            });
        }

        #[unsafe(method(previewFinished:))]
        fn preview_finished(&self, _timer: &NSTimer) {
            crate::objc_guard::guarded_void("preview_finished", || {
                self.ivars().preview_started.set(None);
                *self.ivars().preview_timer.borrow_mut() = None;
                if let Some(ui) = self.ivars().ui.borrow().as_ref()
                    && let Some(general) = ui.general.as_ref()
                {
                    general.motion_preview.stop();
                }
            });
        }

        #[unsafe(method(memoryRefresh:))]
        fn memory_refresh(&self, _timer: &NSTimer) {
            crate::objc_guard::guarded_void("memory_refresh", || {
                *self.ivars().memory_refresh_timer.borrow_mut() = None;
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
                    pages::update_memory(memory, &session, narrow, "refresh");
                }
                gate::note_build_stage("memory_update", started.elapsed().as_micros() as u64);
                gate::trace_mark("memory_update_end");
            });
        }

        #[unsafe(method(previewRekey:))]
        fn preview_rekey(&self, _timer: &NSTimer) {
            crate::objc_guard::guarded_void("preview_rekey", || {
                *self.ivars().preview_rekey_timer.borrow_mut() = None;
                if !self.ivars().preview_restore_key.replace(false) {
                    return;
                }
                let Some(window) = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone())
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
                if window.isVisible() && !window.isKeyWindow() && over_panel {
                    window.makeKeyWindow();
                    session_log::log("preview rekey");
                }
            });
        }

        #[unsafe(method(postSwitchApply:))]
        fn post_switch_apply(&self, _sender: Option<&AnyObject>) {
            crate::objc_guard::guarded_void("post_switch_apply", || {
                let index = self.ivars().pending_switch.get();
                if index > 2 {
                    return;
                }
                let (pane, predisplayed) = {
                    let ui = self.ivars().ui.borrow();
                    let Some(ui) = ui.as_ref() else {
                        return;
                    };
                    (ui.pane, ui.predisplayed[index])
                };
                if pane != index {
                    return;
                }
                // Finish the predisplay that the click may have interrupted: every card must
                // be visible with rasterised glyphs before the next frame.
                if let Some(ui) = self.ivars().ui.borrow().as_ref()
                    && let Some(page) = ui.pages[index].as_ref()
                    && let Some(column) = page.subviews().iter().next()
                    && let Some(stack) = column.subviews().iter().next()
                {
                    for card in stack.subviews().iter() {
                        card.setHidden(false);
                        card.setAlphaValue(1.0);
                    }
                }
                self.select_row(index);
                if !predisplayed {
                    session_log::log(&format!("post_switch_predisplay index={index}"));
                    if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
                        ui.predisplayed[index] = true;
                    }
                }
                gate::trace_mark("post_switch_apply");
                let started = Instant::now();
                if index == 1 {
                    if perf_flag("GLANCE_PERF_MEDIA_RECHECK") {
                        self.ivars().deferred_media_recheck_pending.set(true);
                        self.schedule_selector_after(sel!(deferredMediaRecheck:), 120);
                    } else if let Some(recheck) =
                        self.ivars().on_recheck_calendar.borrow().as_ref()
                    {
                        recheck();
                    }
                }
                self.apply_snapshot_for_pane(index);
                session_log::log(&format!(
                    "post_switch_apply index={index} us={}",
                    started.elapsed().as_micros()
                ));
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
                if !self.ivars().scroll_edge_pending.replace(true) {
                    // SAFETY: `self` is a live main-thread object and the selector is declared
                    // below; AppKit runs it on the next run-loop turn.
                    unsafe {
                        let _: () = msg_send![
                            self,
                            performSelector: sel!(deferredScrollEdge:),
                            withObject: std::ptr::null_mut::<objc2::runtime::AnyObject>(),
                            afterDelay: 0.0
                        ];
                    }
                }
            });
        }

        #[unsafe(method(deferredScrollEdge:))]
        fn deferred_scroll_edge(&self, _sender: Option<&objc2::runtime::AnyObject>) {
            crate::objc_guard::guarded_void("deferred_scroll_edge", || {
                self.ivars().scroll_edge_pending.set(false);
                self.update_scroll_edge();
                if real_input() {
                    let _ = write_real_input_targets();
                }
            });
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _notification: &NSNotification) {
            crate::objc_guard::guarded_void("window_did_resize", || {
            if session_log::enabled()
                && let Some(window) = self.ivars().ui.borrow().as_ref().map(|ui| ui.window.clone())
            {
                let frame = window.frame();
                session_log::log(&format!(
                    "frame_resize x={:.1} y={:.1} w={:.1} h={:.1}",
                    frame.origin.x, frame.origin.y, frame.size.width, frame.size.height
                ));
            }
            self.apply_snapshot();
            self.update_scroll_edge();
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
            qa_force_active: Cell::new(false),
            qa_menu: RefCell::new(None),
            qa_menu_path: RefCell::new(None),
            status: status.clone(),
            session: RefCell::new(SettingsSession::new(request.config.clone())),
            ui: RefCell::new(None),
            on_close: RefCell::new(Some(request.on_close.clone())),
            on_focus_change: Some(request.on_focus_change.clone()),
            on_recheck_calendar: RefCell::new(Some(request.on_recheck_calendar.clone())),
            timer: RefCell::new(None),
            preview_timer: RefCell::new(None),
            clock: Instant::now(),
            reduced_motion: Cell::new(views::reduce_motion_enabled()),
            suppress_selection: Cell::new(false),
            first_show: Cell::new(false),
            initial_pane: Cell::new(0),
            activation_done: Cell::new(false),
            last_memory_presentation: RefCell::new(None),
            build: RefCell::new(None),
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
            preview_rekey_timer: RefCell::new(None),
            skip_memory_update_once: Cell::new(false),
            pending_switch: Cell::new(usize::MAX),
            first_switch_done: Cell::new(false),
            memory_sixth_pending: Cell::new(false),
            memory_sixth_done: Cell::new(false),
            deferred_media_recheck_pending: Cell::new(false),
            memory_refresh_timer: RefCell::new(None),
            observer_count: Cell::new(0),
            stress: RefCell::new(None),
            stress_timer: RefCell::new(None),
        });
        // SAFETY: Initializing the allocated NSObject subclass.
        let controller: Retained<Self> = unsafe { msg_send![super(this), init] };
        Ok(controller)
    }

    /// Builds and shows a window that `open_or_focus` created on a previous turn. The chrome is
    /// built in bounded stages on successive main-queue turns; the initial pane follows the
    /// first frame. Returns without doing anything when the request was cancelled while pending.
    fn configure_and_show(&self, request: SettingsRequest, focused: bool) -> Result<(), String> {
        session_log::log("work start");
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
            session.model_mut().sync_from_notch(
                request.config,
                request.displays,
                request.calendar_auth,
                request.phase,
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
            page_scroll: None,
            footer_phase: None,
            footer_dot: None,
        });
        self.advance_build();
        Ok(())
    }

    fn install_predisplay_monitor(&self) {
        if PREDISPLAY_MONITOR.with(|slot| slot.borrow().is_some()) {
            return;
        }
        let handler = block2::RcBlock::new(|event: *mut NSEvent| -> *mut NSEvent {
            PREDISPLAY_INPUT.set(true);
            event
        });
        let mask = NSEventMask::KeyDown
            | NSEventMask::LeftMouseDown
            | NSEventMask::RightMouseDown
            | NSEventMask::OtherMouseDown;
        // SAFETY: the monitor is installed on the main thread and returns the event unchanged.
        let token: Option<Retained<AnyObject>> = unsafe {
            msg_send![
                objc2::class!(NSEvent),
                addLocalMonitorForEventsMatchingMask: mask,
                handler: &*handler
            ]
        };
        PREDISPLAY_MONITOR.with(|slot| *slot.borrow_mut() = token);
    }

    fn remove_predisplay_monitor(&self) {
        if let Some(token) = PREDISPLAY_MONITOR.with(|slot| slot.borrow_mut().take()) {
            // SAFETY: the token came from addLocalMonitorForEventsMatchingMask.
            unsafe {
                let _: () = msg_send![objc2::class!(NSEvent), removeMonitor: &*token];
            }
        }
        PREDISPLAY_INPUT.set(false);
    }

    fn schedule_selector_after(&self, selector: objc2::runtime::Sel, millis: u64) {
        // Wake on a background thread and then hand the selector to the main queue. A main-run
        // loop `afterDelay:` timer coalesces with the gate's 1 ms tick and looks like a 20 ms
        // main-thread block.
        std::thread::Builder::new()
            .name("glance-settings-delay".into())
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(millis));
                schedule_main_unsend(move || {
                    let controller = CURRENT_CONTROLLER.with(|slot| slot.borrow().clone());
                    if let Some(controller) = controller {
                        // SAFETY: the controller is live on the main thread and the selector is
                        // defined on it; invoking it directly keeps the wake free of timer
                        // coalescing with the 1 ms gate tick. `performSelector:` is declared to
                        // return `id`, so the send must be typed that way even though these
                        // selectors return void and the value is discarded (debug builds verify
                        // the send's declared return type against the selector signature).
                        let _: *mut AnyObject =
                            unsafe { msg_send![&*controller, performSelector: selector] };
                    }
                });
            })
            .ok();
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
        let started = Instant::now();
        gate::trace_mark("stage_start");
        let outcome = crate::objc_guard::guarded(
            "build_stage",
            Some(Err(String::from("build stage panicked"))),
            || self.run_build_stage(stage),
        );
        let us = started.elapsed().as_micros() as u64;
        gate::trace_mark("stage_end");
        session_log::log(&format!("build stage={} us={us}", stage.name()));
        gate::note_build_stage(stage.name(), us);
        match outcome {
            Some(Ok(next)) => {
                if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
                    build.stage = next;
                }
                // SAFETY: `self` is a live controller; the +1 retain keeps it alive until the
                // scheduled stage runs (and the stage checks for cancellation).
                let controller = unsafe { Retained::retain(self as *const Self as *mut Self) };
                if let Some(controller) = controller {
                    // A zero-delay performSelector timer (not a main-queue block) lets the
                    // run loop service the 8 ms gate tick between stages. Back-to-back queue
                    // blocks starved it and looked like one 30 ms main-thread block.
                    // SAFETY: `controller` is an owned +1 retain of the live controller and
                    // the selector is its own advance method; the null object is accepted.
                    let _: () = unsafe {
                        msg_send![
                            &*controller,
                            performSelector: sel!(advanceBuild:),
                            withObject: std::ptr::null_mut::<AnyObject>(),
                            afterDelay: 0.0
                        ]
                    };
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
        eprintln!("glance: Settings build failed: {reason}");
        self.ivars().status.set_pending_open(false);
        *self.ivars().build.borrow_mut() = None;
        self.teardown_and_close();
    }

    fn run_build_stage(&self, stage: BuildStage) -> Option<Result<BuildStage, String>> {
        match stage {
            BuildStage::Window => Some(self.build_window()),
            BuildStage::Content => Some(self.build_content()),
            BuildStage::SidebarHeader => Some(self.build_sidebar_header()),
            BuildStage::SidebarTable => Some(self.build_sidebar_table()),
            BuildStage::TableRows => Some(self.build_table_rows()),
            BuildStage::TableLayout => Some(self.build_table_layout()),
            BuildStage::SidebarFooter => Some(self.build_sidebar_footer()),
            BuildStage::SidebarLayout => Some(self.build_sidebar_layout()),
            BuildStage::SidebarLayoutTail => Some(self.build_sidebar_layout_tail()),
            BuildStage::Detail => Some(self.build_detail()),
            BuildStage::Ui => Some(self.build_ui()),
            BuildStage::InitialPane => Some(self.build_initial_pane()),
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
            NSSize::new(WINDOW_MIN_W, WINDOW_MIN_H),
        ));
        sidebar.setFrame(NSRect::new(
            NSPoint::ZERO,
            NSSize::new(SIDEBAR_WIDTH, WINDOW_MIN_H),
        ));
        sidebar.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable);
        detail.setFrame(NSRect::new(
            NSPoint::new(SIDEBAR_WIDTH, 0.0),
            NSSize::new(WINDOW_MIN_W - SIDEBAR_WIDTH, WINDOW_MIN_H),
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
            NSSize::new(1.0, WINDOW_MIN_H),
        ));
        sidebar_edge.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        sidebar.addSubview(&sidebar_edge);
        content.addSubview(&detail);
        content.setWantsLayer(false);
        window.setContentView(Some(&content));
        window.setContentSize(NSSize::new(WINDOW_MIN_W, WINDOW_MIN_H));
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
            build.sidebar_stack = Some(sidebar_stack.clone());
        }
        // The first sidebar layout was a 29 ms implicit turn when left to the run loop. Do it
        // here as a measured stage; if it is over budget the stage trace says which part.
        gate::trace_mark("header_layout_begin");
        sidebar_stack.layoutSubtreeIfNeeded();
        gate::trace_mark("header_layout_done");
        gate::trace_mark("header_done");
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
        let (content_top, content_bottom) = content_layout_anchors(&window)?;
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

        let page_scroll = views::page_scroll_shell(mtm);
        views::observe_scroll_edge(self, &page_scroll);
        detail.addSubview(&page_scroll);
        page_scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        page_scroll
            .topAnchor()
            .constraintEqualToAnchor_constant(&content_top, 8.0)
            .setActive(true);
        page_scroll
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&content_bottom, -16.0)
            .setActive(true);
        page_scroll
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&detail.leadingAnchor(), 24.0)
            .setActive(true);
        detail
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&page_scroll.trailingAnchor(), 24.0)
            .setActive(true);

        if let Some(build) = self.ivars().build.borrow_mut().as_mut() {
            build.bar_separator = Some(bar_separator);
            build.page_scroll = Some(page_scroll);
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
        let (window, table, bar_separator, page_scroll, footer_phase, footer_dot, detail) = {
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
                    .page_scroll
                    .clone()
                    .ok_or_else(|| String::from("no scroll"))?,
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
            page_scroll,
            pages,
            scrolls,
            pane: usize::MAX,
            predisplayed: [false; 3],
            predisplay_in_flight: None,
            predisplay_cards: 0,
            pane_layout: Vec::new(),
            pane_cards_laid_out: [0; 3],
            pane_laid_out: [false; 3],
            pane_layout_scheduled: false,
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
        Ok(BuildStage::InitialPane)
    }

    /// Builds, lays out and attaches the pane the window opens on while the window is still
    /// hidden. This is an accepted pre-show stage (ceil 20 ms); after `present` no pane work
    /// remains that can exceed the 8 ms interaction budget.
    fn build_initial_pane(&self) -> Result<BuildStage, String> {
        gate::trace_mark("initial_pane_begin");
        let index = self.ivars().initial_pane.get();
        if !self.ensure_page(index) {
            return Ok(BuildStage::OrderFront);
        }
        let (page, scroll) = {
            let ui = self.ivars().ui.borrow();
            let Some(ui) = ui.as_ref() else {
                return Ok(BuildStage::OrderFront);
            };
            (ui.pages[index].clone(), ui.scrolls[index].clone())
        };
        if let Some(page) = page {
            page.layoutSubtreeIfNeeded();
        }
        if let Some(scroll) = scroll {
            scroll.layoutSubtreeIfNeeded();
        }
        if let Some(ui) = self.ivars().ui.borrow_mut().as_mut() {
            ui.pane_laid_out[index] = true;
            ui.pane_layout.retain(|&queued| queued != index);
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
        let _ = focus::activate_settings_app();
        if let Some(window) = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone())
        {
            window.makeKeyWindow();
        }
        std::thread::Builder::new()
            .name("glance-settings-activate-retry".into())
            .spawn(|| {
                std::thread::sleep(Duration::from_millis(150));
                schedule_main_unsend(|| {
                    if let Some(mtm) = MainThreadMarker::new()
                        && !NSApplication::sharedApplication(mtm).isActive()
                    {
                        let _ = focus::activate_settings_app();
                    }
                });
            })
            .ok();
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

    fn nudge_hover(&self, delta: f64) {
        let current = self
            .ivars()
            .session
            .borrow()
            .model()
            .config()
            .hover_delay_ms;
        let next = (current as f64 + delta).clamp(0.0, 600.0) as u64;
        self.ivars().session.borrow_mut().set_hover_delay_ms(next);
        self.refresh_after_change();
    }

    fn refresh_after_change(&self) {
        session_log::log(&format!(
            "action tab={} hash={}",
            self.ivars().session.borrow().model().active_tab() as u8,
            qa_state_fingerprint()
        ));
        self.ivars().session.borrow_mut().model_mut();
        self.apply_snapshot();
        self.publish_status();
        self.schedule_timer();
    }

    fn preview_motion(&self) {
        if self.ivars().reduced_motion.get() {
            session_log::log("preview skip=reduced-motion");
            return;
        }
        gate::note_preview();
        session_log::log("preview start");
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
        if let Some(timer) = self.ivars().preview_timer.borrow_mut().take() {
            views::timer_invalidate(&timer);
        }
        if let Some(timer) = self.ivars().memory_refresh_timer.borrow_mut().take() {
            views::timer_invalidate(&timer);
        }
        if let Some(timer) = self.ivars().preview_rekey_timer.borrow_mut().take() {
            views::timer_invalidate(&timer);
        }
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
        // SAFETY: The target is this live controller and the selector is an `@objc` method.
        let rekey = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                duration + exit + 0.25,
                self,
                sel!(previewRekey:),
                None,
                false,
            )
        };
        *self.ivars().preview_rekey_timer.borrow_mut() = Some(rekey);
        // One one-shot timer only, to clear the running flag; the spring itself is animated by
        // Core Animation in the window server.
        // SAFETY: The target is this live controller and the selector is an `@objc` method.
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                duration,
                self,
                sel!(previewFinished:),
                None,
                false,
            )
        };
        *self.ivars().preview_timer.borrow_mut() = Some(timer);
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
                pages::update_memory(
                    memory,
                    &session,
                    ui.window.frame().size.width < 900.0,
                    "snapshot",
                );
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
                            "pane",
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
        status.set_ready(visible && self.ivars().first_show.get());
    }

    fn schedule_timer(&self) {
        if let Some(timer) = self.ivars().timer.borrow_mut().take() {
            views::timer_invalidate(&timer);
        }
        let next = self.ivars().session.borrow().next_deadline();
        let Some(due) = next else {
            return;
        };
        let interval = (due - self.now()).max(0.001);
        // SAFETY: The target is this live controller and the selector is an `@objc` method.
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                interval,
                self,
                sel!(timerFired:),
                None,
                false,
            )
        };
        *self.ivars().timer.borrow_mut() = Some(timer);
    }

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
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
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
                _ => return false,
            }
        };
        gate::trace_mark("pane_built");
        let mut guard = self.ivars().ui.borrow_mut();
        let Some(ui) = guard.as_mut() else {
            return false;
        };
        // Each pane keeps its own scroll view; switching is an isHidden toggle, not a document
        // swap plus a whole-tree layout pass.
        let anchor_scroll = ui.page_scroll.clone();
        let scroll = views::page_scroll_shell(mtm);
        views::observe_scroll_edge(self, &scroll);
        // Frame-based, like the detail panel: adding a constrained scroll to the window forced
        // a full constraint solve over every retained pane (~20 ms per pane install).
        scroll.setTranslatesAutoresizingMaskIntoConstraints(true);
        scroll.setFrame(anchor_scroll.frame());
        scroll.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        ui.detail.addSubview(&scroll);
        gate::trace_mark("pane_scroll_added");
        scroll.setDocumentView(Some(&view));
        let width = view
            .widthAnchor()
            .constraintEqualToAnchor(&scroll.contentView().widthAnchor());
        width.setActive(true);
        // Lay the pane out once while it sits behind the active pane, so its first unhide is
        // a z-order change and not a 20 ms first layout on the user's click.
        ui.detail.addSubview_positioned_relativeTo(
            &scroll,
            objc2_app_kit::NSWindowOrderingMode::Below,
            Some(&anchor_scroll),
        );
        gate::trace_mark("pane_layout_enqueue");
        ui.pane_layout.push(index);
        ui.pane_cards_laid_out[index] = 0;
        ui.pane_laid_out[index] = false;
        scroll.setHidden(true);
        gate::trace_mark("pane_hidden");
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
        let schedule_layout = !ui.pane_layout_scheduled;
        if schedule_layout {
            ui.pane_layout_scheduled = true;
        }
        gate::trace_mark("pane_ensure_done");
        drop(guard);
        if schedule_layout {
            // SAFETY: schedules a selector defined on this live controller.
            let _: () = unsafe {
                msg_send![
                    self,
                    performSelector: sel!(layoutNextPane:),
                    withObject: std::ptr::null_mut::<AnyObject>(),
                    afterDelay: 0.0
                ]
            };
        }
        true
    }

    fn attach_page(&self, index: usize) {
        gate::trace_mark("attach_begin");
        if !self.ensure_page(index) {
            return;
        }
        gate::trace_mark("attach_ensured");
        {
            let ui = self.ivars().ui.borrow();
            if let Some(ui) = ui.as_ref()
                && !ui.pane_laid_out[index]
            {
                // The switch turn only toggles visibility. An early click must not force a
                // layout here; the post-switch turn finishes it after the frame commits.
                session_log::log(&format!("switch unlaid index={index}"));
            }
        }
        {
            let mut guard = self.ivars().ui.borrow_mut();
            let Some(ui) = guard.as_mut() else {
                return;
            };
            if ui.pane == index {
                return;
            }
            if let Some(scroll) = ui.scrolls[index].clone() {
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
                // The detail panel is created with an empty placeholder page scroll so its
                // constraints have an anchor. Once real panes exist the placeholder (and any
                // other orphaned pane scroll left in the hierarchy) must not stay visible: it
                // sits above the active pane and swallows every real mouse click.
                let scroll_class = objc2_app_kit::NSScrollView::class();
                for sub in ui.detail.subviews().iter() {
                    // SAFETY: `sub` is a live subview of the detail panel.
                    let is_scroll: bool = unsafe { msg_send![&*sub, isKindOfClass: scroll_class] };
                    if is_scroll {
                        let active = ui.scrolls[index].as_ref().is_some_and(|active| {
                            std::ptr::eq(
                                Retained::as_ptr(active) as *const (),
                                Retained::as_ptr(&sub) as *const (),
                            )
                        });
                        sub.setHidden(!active);
                    }
                }
                gate::trace_mark("attach_unhide_begin");
                scroll.setHidden(false);
                gate::trace_mark("attach_unhide_done");
                ui.page_scroll = scroll;
            }
            ui.pane = index;
        }
        gate::trace_mark("attach_done");
        self.update_scroll_edge();
        if real_input() {
            write_real_input_targets();
        }
    }

    /// Applies a cheap light sample to the hidden Memory pane during pre-display so the first
    /// switch shows already-rendered values and does not invalidate the pane.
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
            pages::update_memory(memory, &session, narrow, "prewarm");
        }
        drop(session);
        self.ivars().last_memory_prewarm.set(Some(Instant::now()));
    }

    fn schedule_memory_refresh(&self) {
        if let Some(timer) = self.ivars().memory_refresh_timer.borrow_mut().take() {
            views::timer_invalidate(&timer);
        }
        // SAFETY: The target is this live controller and the selector is an `@objc` method.
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.2,
                self,
                sel!(memoryRefresh:),
                None,
                false,
            )
        };
        *self.ivars().memory_refresh_timer.borrow_mut() = Some(timer);
    }

    fn show_pane(&self, index: usize) {
        gate::trace_mark("switch_begin");
        let started = Instant::now();
        // The initial table selection also calls show_pane; it is not the user's first switch.
        let first_switch =
            !self.ivars().first_switch_done.get() && index != 0 && self.ivars().status.is_ready();
        if first_switch {
            self.ivars().first_switch_done.set(true);
        }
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
        // Signposts for the first-Memory-switch variance: pre-state at the click and the next
        // display-link frame after the handler. Attribution only; no behaviour change.
        let memory_before = if index == 2 && session_log::enabled() {
            let ui = self.ivars().ui.borrow();
            ui.as_ref().map(|ui| {
                (
                    ui.pane_laid_out[2],
                    ui.predisplayed[2],
                    ui.predisplay_in_flight,
                    gate::stats(),
                )
            })
        } else {
            None
        };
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
        self.install_focus_chain(index);
        gate::trace_mark("switch_focus");
        // Invariant: the switch turn only toggles visibility of an already laid-out and
        // pre-displayed pane. No snapshot/label application and no telemetry work here; the
        // post-switch turn applies the current values after this turn's frame commits.
        self.ivars().pending_switch.set(index);
        self.schedule_selector_after(sel!(postSwitchApply:), 24);
        if first_switch && self.ivars().memory_sixth_pending.get() {
            // The first non-General switch has committed by now; draw the deferred sixth
            // Memory card behind it, well outside the switch's 80 ms drop window.
            self.schedule_selector_after(sel!(predisplayMemorySixth:), 120);
        }
        gate::trace_mark("switch_snapshot");
        self.publish_status();
        self.schedule_timer();
        gate::trace_mark("switch_end");
        gate::note_handler(started.elapsed().as_micros() as u64);
        if let Some((laid, predisplayed, inflight, before)) = memory_before {
            let seq = gate::frame_seq();
            let handler = started;
            session_log::log(&format!(
                "sw index=2 laid={laid} predisplayed={predisplayed} inflight={inflight:?} presampled={presampled}"
            ));
            std::thread::Builder::new()
                .name("glance-sw-frame".into())
                .spawn(move || {
                    let deadline = Instant::now() + Duration::from_millis(60);
                    while gate::frame_seq() == seq && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let after = gate::stats();
                    session_log::log(&format!(
                        "sw_frame index=2 delta_us={} frame_gaps={} max_gap={} tick_gaps={} max_tick={}",
                        handler.elapsed().as_micros(),
                        after.frame_gaps.saturating_sub(before.frame_gaps),
                        after.max_frame_gap_ms.max(before.max_frame_gap_ms),
                        after.tick_gaps.saturating_sub(before.tick_gaps),
                        after.max_tick_gap_ms.max(before.max_tick_gap_ms),
                    ));
                })
                .ok();
        }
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
        let clip = ui.page_scroll.contentView();
        let scrolled = clip.bounds().origin.y > 0.5;
        ui.bar_separator.setHidden(!scrolled);
    }

    fn flash_scroller(&self) {
        let Ok(guard) = self.ivars().ui.try_borrow() else {
            return;
        };
        let Some(scroll) = guard.as_ref().map(|ui| ui.page_scroll.clone()) else {
            return;
        };
        // SAFETY: The shared page scroll view is live; `flashScrollers` is its own method.
        let _: () = unsafe { msg_send![&*scroll, flashScrollers] };
    }

    fn window_became_key(&self) {
        if let Some(recheck) = self.ivars().on_recheck_calendar.borrow().as_ref() {
            recheck();
        }
        self.flash_scroller();
        self.update_scroll_edge();
        if !self.window_is_active() {
            return;
        }
        let tab = self.ivars().session.borrow().model().active_tab();
        let now = self.now();
        self.ivars().session.borrow_mut().enable_auto_refresh(now);
        if tab == SettingsTab::MemoryAndPerformance && !self.ivars().session.borrow().is_measuring()
        {
            self.ivars().session.borrow_mut().refresh_telemetry();
            self.apply_snapshot();
            self.publish_status();
            self.schedule_timer();
        }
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
        // Harness/gate/live paths place Settings at the screen's bottom-left (inside the
        // visible frame, so the Dock and menu bar are respected) before ordering it front.
        if harness_bottom_left() {
            place_bottom_left(&window);
        }
        gate::trace_mark("show_place");
        // First layout of the chrome/table must happen before the window is ordered front; it is
        // the remaining open-path block (~50-100 ms on the first build) and is tracked as the
        // target-3 open residual.
        if let Some(content) = window.contentView() {
            gate::trace_mark("show_layout_begin");
            content.layoutSubtreeIfNeeded();
            gate::trace_mark("show_layout_done");
        }
        // The staged pane/layout work can leave the window at the content view's fitting
        // height; pin the designed size immediately before ordering front. Only the first
        // show does this: `reopen` must preserve a size the user chose by dragging the edge.
        if !self.ivars().first_show.get() {
            window.setContentSize(NSSize::new(WINDOW_MIN_W, WINDOW_MIN_H));
        }
        self.ivars().activation_done.set(false);
        if focused {
            let _ = focus::begin_settings_focus();
            match activation_mode() {
                ActivationMode::NonactivatingPanel => {
                    // A non-activating panel is key without activating the app; the user's app
                    // keeps focus and the panel behaves like a normal titled window.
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
                    std::thread::Builder::new()
                        .name("glance-settings-fallback".into())
                        .spawn(|| {
                            std::thread::sleep(Duration::from_millis(300));
                            schedule_main_unsend(|| {
                                if let Some(controller) =
                                    CURRENT_CONTROLLER.with(|slot| slot.borrow().clone())
                                {
                                    controller.activate_after_menu();
                                }
                            });
                        })
                        .ok();
                    window.orderFrontRegardless();
                }
                ActivationMode::Immediate => {
                    let _ = focus::activate_settings_app();
                    window.orderFrontRegardless();
                }
            }
            if qa {
                window.makeKeyWindow();
                qa_activate_app();
            }
        } else {
            window.orderFrontRegardless();
        }
        gate::trace_mark("show_ordered");
        window.displayIfNeeded();
        gate::trace_mark("show_displayed");
        let initial_pane = self.ivars().ui.borrow().as_ref().map(|ui| ui.pane);
        if let Some(pane) = initial_pane
            && pane < 3
            && let Some(ui) = self.ivars().ui.borrow_mut().as_mut()
        {
            // The initial pane is visible and drawn by the first frame; mark it so the
            // predisplay loop does not treat it as unfinished.
            ui.predisplayed[pane] = true;
        }
        if focused && !qa {
            // Making the panel key is a WindowServer round-trip (~5 ms measured). Order it
            // front and display first, then key it on the next run-loop turn so the visible
            // frame is not blocked by that round-trip.
            // SAFETY: schedules a selector defined on this live controller.
            unsafe {
                let _: () = msg_send![
                    self,
                    performSelector: sel!(makeKeyDeferred:),
                    withObject: std::ptr::null_mut::<AnyObject>(),
                    afterDelay: 0.0
                ];
            }
        }
        if session_log::enabled() {
            let mtm = MainThreadMarker::new();
            let active = mtm.is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive());
            session_log::log(&format!(
                "show active={active} key={} panel={}",
                window.isKeyWindow(),
                window.isVisible()
            ));
        }
        gate::note_shown(&window);
        if real_input() {
            write_real_input_targets();
        }
        session_log::log(&format!(
            "state hash={} level={}",
            qa_state_fingerprint(),
            window.level()
        ));
        self.ivars().first_show.set(true);
        // Build the panes the user did not open on, on the next run-loop turns. They are hidden
        // but retained, so the first tab switch is an isHidden toggle rather than a 12-23 ms
        // construction on the click. This happens after the first frame, before a hand can
        // reach the sidebar.
        if std::env::var_os("GLANCE_NO_PANE_PREBUILD").is_none() {
            // SAFETY: schedules a selector defined on this live controller.
            unsafe {
                let _: () = msg_send![
                    self,
                    performSelector: sel!(prebuildNextPane:),
                    withObject: std::ptr::null_mut::<AnyObject>(),
                    afterDelay: 0.03
                ];
            }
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
        gate::trace_mark("show_end");
    }

    fn reopen(&self, request: SettingsRequest, focused: bool) {
        {
            let mut session = self.ivars().session.borrow_mut();
            session.model_mut().sync_from_notch(
                request.config,
                request.displays,
                request.calendar_auth,
                request.phase,
            );
            session.model_mut().sync_media_helper(request.media_helper);
            let now = self.now();
            session.open_on_tab(request.tab, now);
        }
        self.attach_page(tab_index(request.tab));
        self.select_row(tab_index(request.tab));
        self.install_focus_chain(tab_index(request.tab));
        self.apply_snapshot();
        self.show(focused);
    }

    fn sync(&self, state: SettingsSync) {
        let mut session = self.ivars().session.borrow_mut();
        session.model_mut().sync_from_notch(
            state.config,
            state.displays,
            state.calendar_auth,
            state.phase,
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
        self.ivars().status.set_pending_open(false);
        *self.ivars().build.borrow_mut() = None;
        self.remove_predisplay_monitor();
        // Keep the controller alive through AppKit's close notification and the callback.
        // SAFETY: `self` is a live Objective-C object for the duration of this method.
        let keep_alive = unsafe { Retained::retain(self as *const Self as *mut Self) };
        let Some(keep_alive) = keep_alive else {
            return;
        };
        if let Some(timer) = self.ivars().timer.borrow_mut().take() {
            views::timer_invalidate(&timer);
        }
        if let Some(timer) = self.ivars().preview_timer.borrow_mut().take() {
            views::timer_invalidate(&timer);
        }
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
        session_log::log("closed");

        let window = self
            .ivars()
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone());
        if let Some(window) = window {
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
        // SAFETY: The target is this live controller and the selector is an `@objc` method.
        let timer = unsafe {
            NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                0.8,
                self,
                sel!(qaMenuCaptureTimer:),
                None,
                false,
            )
        };
        // SAFETY: `timer` is live and the common run-loop mode is a valid AppKit mode.
        unsafe {
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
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
            .map(|ui| ui.page_scroll.clone())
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

    fn qa_focus(&self, kind: &str) {
        let guard = self.ivars().ui.borrow();
        let Some(ui) = guard.as_ref() else {
            return;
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
            return;
        };
        let window = ui.window.clone();
        drop(guard);
        let _ = window.makeFirstResponder(Some(&target));
        target.setNeedsDisplayInRect(target.bounds());
        window.displayIfNeeded();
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
        NSRect::new(NSPoint::ZERO, NSSize::new(WINDOW_MIN_W, WINDOW_MIN_H)),
        style,
    );
    if nonactivating {
        window.setBecomesKeyOnlyIfNeeded(false);
        window.setFloatingPanel(false);
        window.setHidesOnDeactivate(false);
        window.setWorksWhenModal(true);
        window.setLevel(objc2_app_kit::NSFloatingWindowLevel);
    }
    window.setTitle(&NSString::from_str("Glance Settings"));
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
    session_log::log(&format!(
        "shell precreated mode={mode} mb={mb:.2} resident_mb={resident:.2}"
    ));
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
    std::thread::Builder::new()
        .name("glance-settings-prewarm".into())
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(2));
            schedule_main_unsend(|| {
                views::prewarm_text_system();
                let arg = gate_shell_arg();
                let mode = std::env::var("GLANCE_SETTINGS_SHELL").ok().or(arg);
                if mode.as_deref() == Some("launch") {
                    precreate_shell();
                }
            });
        })
        .ok();
}

pub fn open_or_focus(
    request: SettingsRequest,
    focused: bool,
    position: Option<(f64, f64)>,
) -> Result<SettingsWindowStatus, String> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| String::from("native Settings must open on the main thread"))?;
    if let Some((x, y)) = position {
        LAST_POSITION.with(|saved| *saved.borrow_mut() = Some((x, y)));
    }
    (request.on_recheck_calendar)();
    session_log::log("request");
    let existing = WINDOW.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|open| (open.status.clone(), open.controller.clone()))
    });
    if let Some((status, controller)) = existing {
        if status.is_open() {
            schedule_main_unsend(move || controller.reopen(request, focused));
            return Ok(status);
        }
        if status.is_pending() {
            // A build is already running; the next open will reuse it.
            return Ok(status);
        }
        WINDOW.with(|slot| *slot.borrow_mut() = None);
    }
    let controller = SettingsWindowController::new(mtm, &request)?;
    session_log::log("open controller created");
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
    schedule_main_unsend(move || {
        if let Err(err) = builder.configure_and_show(request, focused) {
            crate::objc_guard::guarded_void("configure_and_show_failure", || {
                builder.fail_build(&err);
            });
        }
    });
    Ok(status)
}

/// Pushes a live snapshot into an already-open window. A closed/missing window is a no-op.
pub fn sync(state: SettingsSync) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.sync(state);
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

/// Schedules main-thread-only work (an AppKit object that is neither Send nor Sync) on the next
/// main-queue turn. The block is copied by the main queue and only ever runs there.
fn schedule_main_unsend(work: impl FnOnce() + 'static) {
    let work = RefCell::new(Some(work));
    let block = block2::RcBlock::new(move || {
        if let Some(work) = work.borrow_mut().take() {
            work();
        }
    });
    // SAFETY: mainQueue is thread-safe and copies the block; the block runs on the main thread.
    unsafe {
        objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&block);
    }
}

fn schedule_main(work: impl FnOnce() + Send + 'static) {
    let work = RefCell::new(Some(work));
    let block = block2::RcBlock::new(move || {
        if let Some(work) = work.borrow_mut().take() {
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

pub fn qa_focus(kind: &str) {
    let controller = WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()));
    if let Some(controller) = controller {
        controller.qa_focus(kind);
    }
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
    session_log::log(&format!(
        "targets frame={:?} content={:?} screen={:?}",
        frame,
        window.contentView().map(|view| view.frame()),
        window.screen().map(|screen| screen.visibleFrame())
    ));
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
        // view a click at its centre actually reaches. The placeholder-scroll defect made the
        // whole detail area hit the clip view instead, while synthetic performClick masked it.
        let active = WINDOW.with(|slot| {
            let guard = slot.try_borrow().ok()?;
            let open = guard.as_ref()?;
            let ui = open.controller.ivars().ui.try_borrow().ok()?;
            let ui = ui.as_ref()?;
            let clip = ui.page_scroll.contentView();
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
            let mut text = format!(" page_scroll={:?}", ui.page_scroll.frame());
            if let Some(doc) = ui.page_scroll.documentView() {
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
            ui.page_scroll.clone(),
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

/// QA-only: every live status flag, so lifecycle tests read the same atomics the host reads.
/// QA-only: first-open state (open, key, app active, window number).
/// QA-only: run a closure on the AppKit main queue (safe wrapper for harness code that cannot
/// use `unsafe` itself).
pub fn qa_schedule_main(work: impl FnOnce() + Send + 'static) {
    let work = std::sync::Mutex::new(Some(work));
    let block = block2::RcBlock::new(move || {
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
    qa_preview_state().is_some_and(|(running, _, runs)| running || runs > 0)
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

/// QA-only: exercise the key-window path without activating the application.
pub fn qa_simulate_key_window() {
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

/// QA-only: the controller's one-shot telemetry timer plus the Preview timer.
pub fn qa_timer_count() -> usize {
    WINDOW.with(|slot| {
        slot.borrow().as_ref().map_or(0, |open| {
            usize::from(open.controller.ivars().timer.borrow().is_some())
                + usize::from(open.controller.ivars().preview_timer.borrow().is_some())
        })
    })
}

/// QA-only: `(running, swatch progress, completed runs)` for the Preview animation.
pub fn qa_preview_state() -> Option<(bool, f64, u64)> {
    let controller =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))?;
    let running = controller.ivars().preview_started.get().is_some();
    let progress = if running { 1.0 } else { 0.0 };
    Some((running, progress, controller.ivars().preview_runs.get()))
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

/// QA-only: walk the explicit nextKeyView graph from the sidebar table (key status independent).
pub fn qa_walk_key_loop() -> Vec<String> {
    let Some(controller) =
        WINDOW.with(|slot| slot.borrow().as_ref().map(|open| open.controller.clone()))
    else {
        return Vec::new();
    };
    let table = {
        let guard = controller.ivars().ui.borrow();
        let Some(ui) = guard.as_ref() else {
            return Vec::new();
        };
        ui.table.clone()
    };
    let mut seen = Vec::new();
    // SAFETY: The table is live; nextKeyView is a normal AppKit query.
    let mut current = unsafe { table.nextKeyView() };
    for _ in 0..24 {
        let Some(view) = current else {
            break;
        };
        if std::ptr::eq(
            Retained::as_ptr(&view) as *const NSView,
            Retained::as_ptr(&table) as *const NSView,
        ) {
            seen.push(String::from("sidebar"));
            // SAFETY: The table is live; nextKeyView is a normal AppKit query.
            current = unsafe { table.nextKeyView() };
            if seen.len() > 1 {
                break;
            }
            continue;
        }
        let id = view
            .identifier()
            .map(|id| id.to_string())
            .filter(|id| !id.is_empty());
        if let Some(id) = id {
            seen.push(id);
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
