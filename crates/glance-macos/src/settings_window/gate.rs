//! Gate instrumentation for `scripts/gate-settings.sh`.
//!
//! This is measurement, not behaviour: it observes the real window (frame cadence, geometry,
//! activation) and delivers clicks through `NSApplication.postEvent`, which is the closest
//! faithful path to a window-server click that does not move the user's cursor. See the gate
//! script for why `CGEvent.postToPid` cannot be used for mouse events (tested: keyboard arrives,
//! mouse is dropped for a non-frontmost window).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSWindow,
};
use objc2_foundation::{
    NSObjectProtocol, NSPoint, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};
use objc2_quartz_core::{CADisplayLink, CAFrameRateRange};

static ARMED: AtomicBool = AtomicBool::new(false);
static SHOW_AT_MS: AtomicU64 = AtomicU64::new(0);
static FIRST_FRAME_AT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_AT_MS: AtomicU64 = AtomicU64::new(0);
static FRAME_SEQ: AtomicU64 = AtomicU64::new(0);
static FRAME_GAPS: AtomicU64 = AtomicU64::new(0);
static MAX_FRAME_GAP_MS: AtomicU64 = AtomicU64::new(0);
static WINDOW_MOVES: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_BITS: AtomicU64 = AtomicU64::new(0);
static MOVE_SAMPLES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static TICK_GAPS: AtomicU64 = AtomicU64::new(0);
static MAX_TICK_GAP_MS: AtomicU64 = AtomicU64::new(0);
static UP_POST_MS: AtomicU64 = AtomicU64::new(0);
static BUILD_STAGES: std::sync::Mutex<Vec<(&'static str, u64)>> = std::sync::Mutex::new(Vec::new());
static TRACE_EPOCH: OnceLock<Instant> = OnceLock::new();
static TRACE_MARKS: Mutex<Vec<(&'static str, u64)>> = Mutex::new(Vec::new());
static TICK_EVENTS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static SEND_START_MS: AtomicU64 = AtomicU64::new(0);
static SEND_END_MS: AtomicU64 = AtomicU64::new(0);
static SELECT_MS: AtomicU64 = AtomicU64::new(0);
static HANDLER_US: AtomicU64 = AtomicU64::new(0);
static LAST_TICK_MS: AtomicU64 = AtomicU64::new(0);
static PREVIEW_AT_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GateStats {
    pub frames: u64,
    pub frame_gaps: u64,
    pub max_frame_gap_ms: u64,
    pub window_moves: u64,
    pub tick_gaps: u64,
    pub max_tick_gap_ms: u64,
    pub shown_ms: u64,
    pub first_frame_ms: u64,
    pub frame_seq: u64,
    pub last_frame_ms: u64,
}

pub fn armed() -> bool {
    ARMED.load(Ordering::Relaxed)
}

/// Arms the gate: starts the 8 ms main-thread tick and resets counters. Must run on main.
pub fn arm() {
    ARMED.store(true, Ordering::Relaxed);
    SHOW_AT_MS.store(0, Ordering::Relaxed);
    FIRST_FRAME_AT_MS.store(0, Ordering::Relaxed);
    LAST_FRAME_AT_MS.store(0, Ordering::Relaxed);
    FRAME_SEQ.store(0, Ordering::Relaxed);
    FRAME_GAPS.store(0, Ordering::Relaxed);
    MAX_FRAME_GAP_MS.store(0, Ordering::Relaxed);
    WINDOW_MOVES.store(0, Ordering::Relaxed);
    LAST_FRAME_BITS.store(0, Ordering::Relaxed);
    TICK_GAPS.store(0, Ordering::Relaxed);
    MAX_TICK_GAP_MS.store(0, Ordering::Relaxed);
    PREVIEW_AT_MS.store(0, Ordering::Relaxed);
    LAST_TICK_MS.store(now_ms(), Ordering::Relaxed);
    // The former 1 ms NSTimer tick is gone: its 8/9 ms "gaps" were timer phase, not
    // main-thread work. Frame cadence comes from the CADisplayLink; real main-thread blocks
    // come from the queue round-trip probe in the gate harness.
}

/// Stops both instruments (used while measuring idle CPU).
pub fn stop_instruments() {
    ARMED.store(false, Ordering::Relaxed);
    TARGET_TIMER.with(|slot| {
        if let Some(timer) = slot.borrow_mut().take() {
            timer.invalidate();
        }
    });
    TARGET_LINK.with(|slot| {
        if let Some(link) = slot.borrow_mut().take() {
            link.invalidate();
        }
    });
}

pub fn reset_tick_window_if_armed() {
    if armed() {
        reset_tick_window();
    }
}

/// Whether the pointer is inside the Settings window (idle CPU is only meaningful when it is not).
fn key_event(code: u16, characters: &str, flags: NSEventModifierFlags) -> bool {
    let Some(window) = super::gate_current_window() else {
        return false;
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let keys = NSString::from_str(characters);
    let Some(event) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::ZERO,
            flags,
            objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &keys,
            &keys,
            false,
            code,
        )
    else {
        return false;
    };
    NSApplication::sharedApplication(mtm).sendEvent(&event);
    true
}

pub fn key_arrow_down() -> bool {
    key_event(125, "\u{f701}", NSEventModifierFlags::empty())
}

pub fn selected_row() -> Option<usize> {
    super::qa_selected_row()
}

pub fn key_tab() -> bool {
    key_event(48, "\t", NSEventModifierFlags::empty())
}

pub fn key_escape() -> bool {
    key_event(53, "\u{1b}", NSEventModifierFlags::empty())
}

pub fn key_cmd_w() -> bool {
    key_event(13, "w", NSEventModifierFlags::Command)
}

pub fn first_responder_class() -> Option<String> {
    let window = super::gate_current_window()?;
    let responder = window.firstResponder()?;
    Some(
        objc2::runtime::AnyObject::class(&responder)
            .name()
            .to_string_lossy()
            .into_owned(),
    )
}

pub fn frontmost_bundle() -> Option<String> {
    let mtm = MainThreadMarker::new()?;
    let _ = mtm;
    use objc2_app_kit::NSWorkspace;
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()?
        .bundleIdentifier()
        .map(|id| id.to_string())
}

pub fn traffic_lights() -> bool {
    let Some(window) = super::gate_current_window() else {
        return false;
    };
    use objc2_app_kit::NSWindowButton;
    window
        .standardWindowButton(NSWindowButton::CloseButton)
        .is_some()
        && window
            .standardWindowButton(NSWindowButton::MiniaturizeButton)
            .is_some()
}

pub fn control_enabled(id: &str) -> bool {
    let Some(window) = super::gate_current_window() else {
        return false;
    };
    let Some(content) = window.contentView() else {
        return false;
    };
    let Some(control) = super::qa_find_view(&content, id) else {
        return false;
    };
    // SAFETY: the control is live and NSControl's isEnabled is a normal property read.
    unsafe {
        let enabled: bool = msg_send![&*control, isEnabled];
        enabled
    }
}

pub fn slider_value(id: &str) -> Option<f64> {
    let window = super::gate_current_window()?;
    let content = window.contentView()?;
    let control = super::qa_find_view(&content, id)?;
    // SAFETY: the control is live; NSSlider's doubleValue is a normal property read.
    Some(unsafe {
        let value: f64 = msg_send![&*control, doubleValue];
        value
    })
}

/// Real-input diagnostic: log every left mouse-down with its window, point and hit view.
pub fn install_mouse_monitor() {
    use objc2::runtime::AnyObject;
    let handler = crate::objc_guard::guarded_block1_ret(
        "settings.gate_mouse_monitor",
        |event: *mut NSEvent| event,
        |event: *mut NSEvent| -> *mut NSEvent {
            // SAFETY: AppKit passes a live NSEvent to a local monitor on the main thread.
            if let Some(event) = unsafe { event.as_ref() } {
                let window = MainThreadMarker::new().and_then(|mtm| event.window(mtm));
                let number = window.as_ref().map(|w| w.windowNumber()).unwrap_or(0);
                let point = event.locationInWindow();
                let hit = window
                    .as_ref()
                    .and_then(|w| w.contentView())
                    .and_then(|content| content.hitTest(point))
                    .map(|view| {
                        objc2::runtime::AnyObject::class(&view)
                            .name()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .unwrap_or_else(|| String::from("nil"));
                glance_core::diag::event(glance_core::diag::Level::Debug, "settings.input")
                    .field("kind", "mouse")
                    .field("win", number)
                    .field("x", format_args!("{:.1}", point.x))
                    .field("y", format_args!("{:.1}", point.y))
                    .field("hit", hit)
                    .emit();
            }
            event
        },
    );
    // SAFETY: the monitor is installed on the main thread and the block returns the event.
    let token: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            objc2::class!(NSEvent),
            addLocalMonitorForEventsMatchingMask: NSEventMask::LeftMouseDown,
            handler: &*handler
        ]
    };
    TARGET_MONITOR.with(|slot| {
        *slot.borrow_mut() = token;
    });
}

/// Real-input diagnostic: log every key-down and the window's first responder.
pub fn install_key_monitor() {
    let handler = crate::objc_guard::guarded_block1_ret(
        "settings.gate_key_monitor",
        |event: *mut NSEvent| event,
        |event: *mut NSEvent| -> *mut NSEvent {
            // SAFETY: AppKit passes a live NSEvent to a local monitor on the main thread.
            if let Some(event) = unsafe { event.as_ref() } {
                let window = MainThreadMarker::new().and_then(|mtm| event.window(mtm));
                let first = window
                    .as_ref()
                    .and_then(|window| window.firstResponder())
                    .map(|responder| {
                        objc2::runtime::AnyObject::class(&responder)
                            .name()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .unwrap_or_else(|| String::from("nil"));
                glance_core::diag::event(glance_core::diag::Level::Debug, "settings.input")
                    .field("kind", "key")
                    .field("keycode", event.keyCode())
                    .field("first", first)
                    .emit();
                let code = event.keyCode();
                // Local monitors see the event before AppKit dispatches it. Re-read the first
                // responder on the main-thread scheduler afterwards so Tab focus moves are observable.
                crate::scheduler::schedule_after(
                    std::time::Duration::from_millis(40),
                    crate::scheduler::ScheduleScope::GLOBAL,
                    move || {
                        let first = super::gate_current_window()
                            .and_then(|window| window.firstResponder())
                            .map(|responder| {
                                objc2::runtime::AnyObject::class(&responder)
                                    .name()
                                    .to_string_lossy()
                                    .into_owned()
                            })
                            .unwrap_or_else(|| String::from("nil"));
                        glance_core::diag::event(glance_core::diag::Level::Debug, "settings.input")
                            .field("kind", "focus_after")
                            .field("keycode", code)
                            .field("first", first)
                            .emit();
                    },
                );
            }
            event
        },
    );
    // SAFETY: the monitor is installed on the main thread and returns the event.
    let token: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            objc2::class!(NSEvent),
            addLocalMonitorForEventsMatchingMask: NSEventMask::KeyDown,
            handler: &*handler
        ]
    };
    TARGET_KEY_MONITOR.with(|slot| *slot.borrow_mut() = token);
}

/// Float-only-while-focused self-check: floating while key, normal after resign, floating again.
pub fn current_level() -> Option<i64> {
    Some(super::gate_current_window()?.level() as i64)
}

pub fn level_transition_check() -> Option<(i64, i64, i64)> {
    let window = super::gate_current_window()?;
    if MainThreadMarker::new().is_none()
        || !NSApplication::sharedApplication(MainThreadMarker::new()?).isActive()
    {
        return None;
    }
    let initial = window.level() as i64;
    window.resignKeyWindow();
    let normal = window.level() as i64;
    // The #155 key gate declines an implicit key request while waiting; the level check is a
    // test-only transition, so ask explicitly before re-keying.
    window.allow_key_request();
    window.makeKeyWindow();
    let restored = window.level() as i64;
    Some((initial, normal, restored))
}

pub fn pointer_inside_window() -> bool {
    let Some(window) = super::gate_current_window() else {
        return false;
    };
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let point = NSEvent::mouseLocation();
    let frame = window.frame();
    point.x >= frame.origin.x
        && point.x <= frame.origin.x + frame.size.width
        && point.y >= frame.origin.y
        && point.y <= frame.origin.y + frame.size.height
}

pub fn reset_tick_window() {
    TICK_GAPS.store(0, Ordering::Relaxed);
    MAX_TICK_GAP_MS.store(0, Ordering::Relaxed);
    LAST_TICK_MS.store(now_ms(), Ordering::Relaxed);
    if let Ok(mut events) = TICK_EVENTS.lock() {
        events.clear();
    }
}

pub fn tick_events() -> Vec<(u64, u64)> {
    TICK_EVENTS
        .lock()
        .map(|events| events.clone())
        .unwrap_or_default()
}

pub fn active_key() -> (bool, bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return (false, false);
    };
    let app = NSApplication::sharedApplication(mtm);
    (app.isActive(), app.keyWindow().is_some())
}

pub fn move_samples() -> Vec<String> {
    MOVE_SAMPLES
        .lock()
        .map(|samples| samples.clone())
        .unwrap_or_default()
}

pub fn reset_frame_window() {
    FRAME_GAPS.store(0, Ordering::Relaxed);
    MAX_FRAME_GAP_MS.store(0, Ordering::Relaxed);
    FRAME_SEQ.store(0, Ordering::Relaxed);
    LAST_FRAME_AT_MS.store(0, Ordering::Relaxed);
}

pub fn click_timing() -> (u64, u64, u64, u64, u64) {
    (
        UP_POST_MS.load(Ordering::Relaxed),
        SEND_START_MS.load(Ordering::Relaxed),
        SEND_END_MS.load(Ordering::Relaxed),
        SELECT_MS.load(Ordering::Relaxed),
        HANDLER_US.load(Ordering::Relaxed),
    )
}

pub fn note_build_stage(name: &'static str, us: u64) {
    if let Ok(mut stages) = BUILD_STAGES.lock() {
        stages.push((name, us));
    }
}

/// A stage's start on the wall clock and on this thread's CPU clock. It derefs to the wall
/// `Instant`, so `elapsed()` is unchanged; the CPU side tells whether a slow stage computed more or
/// waited more (on a Stage Host the visible tier is slower and the cause decides the remedy).
pub struct StageClock {
    wall: Instant,
    cpu_ns: u64,
}

impl StageClock {
    pub fn start() -> Self {
        Self {
            wall: Instant::now(),
            cpu_ns: thread_cpu_ns(),
        }
    }

    /// CPU time this thread spent since `start`, in microseconds.
    pub fn cpu_us(&self) -> u64 {
        thread_cpu_ns().saturating_sub(self.cpu_ns) / 1_000
    }
}

impl std::ops::Deref for StageClock {
    type Target = Instant;
    fn deref(&self) -> &Instant {
        &self.wall
    }
}

#[allow(unsafe_code)]
fn thread_cpu_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec and the clock id is a constant.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } != 0 {
        return 0;
    }
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

static BUILD_STAGE_CPU: Mutex<Vec<(&'static str, u64)>> = Mutex::new(Vec::new());

/// Records a build stage's wall time (as `note_build_stage`) and its main-thread CPU time.
pub fn note_build_stage_clock(name: &'static str, us: u64, clock: &StageClock) {
    note_build_stage(name, us);
    if let Ok(mut cpu) = BUILD_STAGE_CPU.lock() {
        cpu.push((name, clock.cpu_us()));
    }
}

/// CPU microseconds per recorded stage, in the order `build_stages` reports wall time.
pub fn build_stage_cpu() -> Vec<(&'static str, u64)> {
    BUILD_STAGE_CPU
        .lock()
        .map(|cpu| cpu.clone())
        .unwrap_or_default()
}

/// Starts a fresh main-thread trace (open or click attribution). Cheap when the gate is off.
pub fn trace_reset() {
    if !armed() {
        return;
    }
    let epoch = TRACE_EPOCH.get_or_init(Instant::now);
    let _ = epoch;
    if let Ok(mut marks) = TRACE_MARKS.lock() {
        marks.clear();
    }
}

/// Records one main-thread event on the gate trace. Same microsecond clock as [`stats`].
pub fn trace_mark(name: &'static str) {
    if !armed() {
        return;
    }
    let epoch = TRACE_EPOCH.get_or_init(Instant::now);
    let us = epoch.elapsed().as_micros() as u64;
    if let Ok(mut marks) = TRACE_MARKS.lock()
        && marks.len() < 512
    {
        marks.push((name, us));
    }
}

pub fn trace_marks() -> Vec<(&'static str, u64)> {
    TRACE_MARKS
        .lock()
        .map(|marks| marks.clone())
        .unwrap_or_default()
}

pub fn build_stages() -> Vec<(&'static str, u64)> {
    BUILD_STAGES
        .lock()
        .map(|stages| stages.clone())
        .unwrap_or_default()
}

pub fn reset_build_stages() {
    if let Ok(mut stages) = BUILD_STAGES.lock() {
        stages.clear();
    }
    if let Ok(mut cpu) = BUILD_STAGE_CPU.lock() {
        cpu.clear();
    }
}

pub fn note_select() {
    if armed() {
        SELECT_MS.store(now_ms(), Ordering::Relaxed);
    }
}

pub fn note_preview() {
    PREVIEW_AT_MS.store(now_ms(), Ordering::Relaxed);
}

pub fn preview_at_ms() -> u64 {
    PREVIEW_AT_MS.load(Ordering::Relaxed)
}

pub fn note_handler(us: u64) {
    if armed() {
        HANDLER_US.store(us, Ordering::Relaxed);
    }
}

pub fn stats() -> GateStats {
    let shown = SHOW_AT_MS.load(Ordering::Relaxed);
    GateStats {
        frames: FRAME_SEQ.load(Ordering::Relaxed),
        frame_gaps: FRAME_GAPS.load(Ordering::Relaxed),
        max_frame_gap_ms: MAX_FRAME_GAP_MS.load(Ordering::Relaxed),
        window_moves: WINDOW_MOVES.load(Ordering::Relaxed),
        tick_gaps: TICK_GAPS.load(Ordering::Relaxed),
        max_tick_gap_ms: MAX_TICK_GAP_MS.load(Ordering::Relaxed),
        shown_ms: shown,
        first_frame_ms: FIRST_FRAME_AT_MS.load(Ordering::Relaxed),
        frame_seq: FRAME_SEQ.load(Ordering::Relaxed),
        last_frame_ms: LAST_FRAME_AT_MS.load(Ordering::Relaxed),
    }
}

pub fn frame_seq() -> u64 {
    FRAME_SEQ.load(Ordering::Relaxed)
}

pub fn last_frame_ms() -> u64 {
    LAST_FRAME_AT_MS.load(Ordering::Relaxed)
}

pub fn shown_ms() -> u64 {
    SHOW_AT_MS.load(Ordering::Relaxed)
}

pub fn first_frame_ms() -> u64 {
    FIRST_FRAME_AT_MS.load(Ordering::Relaxed)
}

/// Called from `show()` after the window is displayed.
pub fn note_shown(window: &NSWindow) {
    if !armed() {
        return;
    }
    SHOW_AT_MS.store(now_ms(), Ordering::Relaxed);
    FIRST_FRAME_AT_MS.store(0, Ordering::Relaxed);
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let target = target(mtm);
    if TARGET_LINK.with(|slot| slot.borrow().is_some()) {
        return;
    }
    // SAFETY: the target is the live gate object; the selector is defined on it.
    let link = unsafe { window.displayLinkWithTarget_selector(&target, sel!(gateFrame:)) };
    link.setPreferredFrameRateRange(CAFrameRateRange {
        minimum: 60.0,
        maximum: 120.0,
        preferred: 120.0,
    });
    // SAFETY: the display link is live and this adds it to the main run loop.
    unsafe {
        link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);
    }
    TARGET_LINK.with(|slot| {
        *slot.borrow_mut() = Some(link);
    });
}

/// Clicks a sidebar row through the queued application event path.
pub fn click_sidebar(index: usize) -> bool {
    let Some(rect) = super::qa_sidebar_row_rect(index) else {
        return false;
    };
    click_point(NSPoint::new(
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    ))
}

/// Clicks a named control through the queued application event path.
pub fn click_control(id: &str) -> bool {
    let Some(window) = super::gate_current_window() else {
        return false;
    };
    let Some(content) = window.contentView() else {
        return false;
    };
    let Some(control) = super::qa_find_view(&content, id) else {
        return false;
    };
    window.displayIfNeeded();
    content.layoutSubtreeIfNeeded();
    // SAFETY: the control is live in this window's hierarchy.
    let rect: objc2_foundation::NSRect = unsafe {
        msg_send![&*control, convertRect: control.bounds(), toView: std::ptr::null::<objc2_app_kit::NSView>()]
    };
    click_point(NSPoint::new(
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    ))
}

pub fn click_point(point: NSPoint) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let _ = mtm;
    let Some(window) = super::gate_current_window() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let make = |kind| {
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
    let Some(down) = make(NSEventType::LeftMouseDown) else {
        return false;
    };
    let Some(up) = make(NSEventType::LeftMouseUp) else {
        return false;
    };
    // Queue both through the application, in order, exactly as the window server would deliver
    // them (the down is processed first and may run a tracking loop that consumes the up).
    // A from-scratch NSEvent has no CGEvent backing, and `postEvent:` does not get it routed
    // by AppKit's event loop (tested). Send the down through NSApplication -> NSWindow, which
    // is the closest faithful path without a real window-server event; the up is queued first
    // so a control's tracking loop can consume it.
    UP_POST_MS.store(now_ms(), Ordering::Relaxed);
    app.postEvent_atStart(&up, false);
    // Start the stall window at delivery, not at the harness's scheduling turn.
    reset_tick_window();
    reset_frame_window();
    trace_mark("click_post");
    SEND_START_MS.store(now_ms(), Ordering::Relaxed);
    app.sendEvent(&down);
    trace_mark("click_sent");
    SEND_END_MS.store(now_ms(), Ordering::Relaxed);
    // If the control selected on mouse-down it did not run a tracking loop, so the mouse-up we
    // queued is still there. Deliver it through the same application path a real mouse-up takes;
    // dropping it made button actions (Preview) unreachable in the gate.
    let past = objc2_foundation::NSDate::distantPast();
    let mut ups = Vec::new();
    for _ in 0..2 {
        let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::LeftMouseUp,
            Some(&past),
            // SAFETY: AppKit's default run-loop mode constant.
            unsafe { objc2_foundation::NSDefaultRunLoopMode },
            true,
        ) else {
            break;
        };
        ups.push(event);
    }
    for event in ups {
        app.sendEvent(&event);
    }
    let _ = app;
    true
}

// -------------------------------------------------------------------------------------------------

use std::cell::RefCell;

thread_local! {
    static TARGET_MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static TARGET_KEY_MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static TARGET_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    static TARGET_LINK: RefCell<Option<Retained<CADisplayLink>>> = const { RefCell::new(None) };
    static TARGET: RefCell<Option<Retained<GateTarget>>> = const { RefCell::new(None) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceSettingsGateTarget"]
    #[ivars = ()]
    struct GateTarget;

    unsafe impl NSObjectProtocol for GateTarget {}

    impl GateTarget {
        #[unsafe(method(gateTick:))]
        fn gate_tick(&self, _timer: &NSTimer) {
            crate::objc_guard::guarded_void("gate_tick", || {
                let now = now_ms();
                let last = LAST_TICK_MS.swap(now, Ordering::Relaxed);
                let gap = now.saturating_sub(last);
                if gap > 8 {
                    TICK_GAPS.fetch_add(1, Ordering::Relaxed);
                    MAX_TICK_GAP_MS.fetch_max(gap, Ordering::Relaxed);
                    trace_mark("tick_gap");
                    let epoch = TRACE_EPOCH.get_or_init(Instant::now);
                    let us = epoch.elapsed().as_micros() as u64;
                    if let Ok(mut events) = TICK_EVENTS.lock()
                        && events.len() < 64
                    {
                        events.push((gap, us));
                    }
                }
            });
        }

        #[unsafe(method(gateFrame:))]
        fn gate_frame(&self, _link: &CADisplayLink) {
            crate::objc_guard::guarded_void("gate_frame", || {
                let now = now_ms();
                trace_mark("frame");
                if SHOW_AT_MS.load(Ordering::Relaxed) != 0
                    && FIRST_FRAME_AT_MS.load(Ordering::Relaxed) == 0
                {
                    FIRST_FRAME_AT_MS.store(now, Ordering::Relaxed);
                }
                let seq = FRAME_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
                let last = LAST_FRAME_AT_MS.swap(now, Ordering::Relaxed);
                let _ = seq;
                if last != 0 {
                    let gap = now.saturating_sub(last);
                    if gap > 9 {
                        FRAME_GAPS.fetch_add(1, Ordering::Relaxed);
                        MAX_FRAME_GAP_MS.fetch_max(gap, Ordering::Relaxed);
                    }
                }
                if let Some(window) = super::gate_current_window() {
                    let frame = window.frame();
                    let bits = format!(
                        "{:.1},{:.1},{:.1},{:.1}",
                        frame.origin.x, frame.origin.y, frame.size.width, frame.size.height
                    );
                    let hash = fnv(&bits);
                    let previous = LAST_FRAME_BITS.swap(hash, Ordering::Relaxed);
                    if previous != 0 && previous != hash {
                        WINDOW_MOVES.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut samples) = MOVE_SAMPLES.lock()
                            && samples.len() < 8
                        {
                            samples.push(bits);
                        }
                    }
                }
            });
        }
    }
);

fn fnv(text: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn target(mtm: MainThreadMarker) -> Retained<GateTarget> {
    TARGET.with(|slot| {
        if let Some(existing) = slot.borrow().as_ref() {
            return existing.clone();
        }
        // SAFETY: allocating and initializing our NSObject subclass on the main thread.
        let created: Retained<GateTarget> = unsafe {
            let this = mtm.alloc::<GateTarget>().set_ivars(());
            msg_send![super(this), init]
        };
        *slot.borrow_mut() = Some(created.clone());
        created
    })
}
