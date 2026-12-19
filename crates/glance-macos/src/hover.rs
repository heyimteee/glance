//! Passive global top-edge pointer and file-drag wake detector for Tier 0 Dormant mode.
//!
//! Uses `NSEvent::addGlobalMonitorForEventsMatchingMask` (`MouseMoved | LeftMouseDown |
//! LeftMouseDragged | LeftMouseUp`) with cached display wake bounds and drag pasteboard
//! change-count filtering. Generates zero polling wakeups when the cursor is stationary
//! or outside the top-center notch region, allocates zero Objective-C objects per mouse
//! move, and requires zero Accessibility or Input Monitoring permissions.

use glance_core::display::{DisplayGeometry, Rect, appkit_point_to_top_down};
use glance_core::platform::PlatformEvent;

/// Boundary-crossing wake events emitted by the passive top-edge monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeWakeEvent {
    PointerEntered,
    PointerLeft,
    DragEntered,
    DragLeft,
    /// Tracking (re)armed; `pointer_inside` reports a cursor already within the wake band.
    Armed {
        pointer_inside: bool,
    },
}

impl EdgeWakeEvent {
    pub const fn into_platform_event(self) -> PlatformEvent {
        match self {
            Self::PointerEntered => PlatformEvent::PointerEnteredNotch,
            Self::PointerLeft => PlatformEvent::PointerLeftNotch,
            Self::DragEntered => PlatformEvent::DragEnteredNotch,
            Self::DragLeft => PlatformEvent::DragLeftNotch,
            Self::Armed { pointer_inside } => PlatformEvent::PointerWakeArmed { pointer_inside },
        }
    }
}

/// Pure, allocation-free boundary-crossing and drag-content filter driving passive edge wakes.
///
/// Separated from AppKit `NSEvent` FFI so every boundary condition, multi-monitor switch,
/// top-edge clamping rule, and drag-pasteboard filter is exhaustively unit-tested.
#[derive(Clone, Debug)]
pub struct PassiveEdgeTracker {
    wake_rect: Option<Rect>,
    leave_rect: Option<Rect>,
    /// Exact compact-pill shape while it is the visible surface. Overrides the notch band.
    focus_rect: Option<Rect>,
    primary_height: f32,
    pointer_inside: bool,
    drag_baseline: Option<isize>,
    content_drag_active: bool,
    drag_inside: bool,
}

impl PassiveEdgeTracker {
    /// Small upward tolerance (pt) above `frame.y` so AppKit sub-pixel top-edge cursor
    /// clamping (`NSEvent::mouseLocation().y >= primary_height`) never misses entry.
    const TOP_EDGE_TOLERANCE: f32 = 1.0;

    pub fn new(displays: &[DisplayGeometry], target_display_id: Option<u32>) -> Self {
        let mut tracker = Self {
            wake_rect: None,
            leave_rect: None,
            focus_rect: None,
            primary_height: 0.0,
            pointer_inside: false,
            drag_baseline: None,
            content_drag_active: false,
            drag_inside: false,
        };
        tracker.set_displays(displays, target_display_id);
        tracker
    }

    pub fn set_displays(&mut self, displays: &[DisplayGeometry], target_display_id: Option<u32>) {
        let next_primary_height = displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| displays.first())
            .map_or(0.0, |d| d.frame.height);

        let active = match target_display_id {
            Some(id) => displays.iter().find(|d| d.display_id == id),
            None => displays
                .iter()
                .find(|d| d.is_primary)
                .or_else(|| displays.first()),
        };

        let next_rect = active.map(DisplayGeometry::top_edge_wake_rect);
        let next_leave = active.map(DisplayGeometry::top_edge_hysteresis_rect);
        // A screen-parameter notification that does not move the target display must not drop
        // the compact pill's focus rect: the machine only re-pushes it when the target changed,
        // so clearing it here would leave the pill's wings dead until the pill changed phase
        // (07-F2). Only a genuinely retargeted geometry invalidates the pill shape.
        let target_changed = next_rect != self.wake_rect || next_leave != self.leave_rect;
        self.primary_height = next_primary_height;
        if target_changed {
            self.focus_rect = None;
            self.wake_rect = next_rect;
            self.leave_rect = next_leave;
            self.pointer_inside = false;
            self.drag_inside = false;
        }
    }

    pub const fn wake_rect(&self) -> Option<Rect> {
        self.wake_rect
    }

    /// The compact pill's exact input shape, or `None` when the notch band owns the pointer.
    pub const fn focus_rect(&self) -> Option<Rect> {
        self.focus_rect
    }

    /// Replaces the passive hover shape. `Some` covers the whole visible compact pill (both
    /// wings), so hovering a wing expands exactly like hovering the notch core.
    pub fn set_focus_rect(&mut self, focus: Option<Rect>) {
        self.focus_rect = focus;
    }

    /// Inset band the pointer must leave once it is already inside the wake zone.
    pub const fn leave_rect(&self) -> Option<Rect> {
        self.leave_rect
    }

    pub const fn primary_height(&self) -> f32 {
        self.primary_height
    }

    /// Whether the last sample was inside the active wake/focus shape.
    pub const fn pointer_inside(&self) -> bool {
        self.pointer_inside
    }

    /// Synchronizes initial inside/outside state from the current top-down pointer position
    /// when arming the monitor and returns whether the pointer is already inside the band.
    ///
    /// A cursor already inside is tracked as inside so a synthetic entry (if the core allows
    /// one) can be debounced rather than firing instantly; a deliberate dismissal still
    /// requires leaving the wake zone first.
    pub fn sync_initial_pointer_top_down(&mut self, x: f32, y: f32) -> bool {
        self.pointer_inside = self.contains_point(x, y, false);
        self.drag_baseline = None;
        self.content_drag_active = false;
        self.drag_inside = false;
        self.pointer_inside
    }

    /// AppKit bottom-up variant of [`Self::sync_initial_pointer_top_down`].
    pub fn sync_initial_pointer_appkit(&mut self, x: f32, y: f32) -> bool {
        let (tx, ty) = appkit_point_to_top_down(self.primary_height, x, y);
        self.sync_initial_pointer_top_down(tx, ty)
    }

    /// Re-evaluates the pointer against a new focus shape without resetting an in-flight
    /// drag. Returns whether the pointer is inside the active shape.
    pub fn sync_focus_pointer_appkit(&mut self, x: f32, y: f32) -> bool {
        let (tx, ty) = appkit_point_to_top_down(self.primary_height, x, y);
        self.pointer_inside = self.contains_point(tx, ty, false);
        self.pointer_inside
    }

    /// Processes a passive `MouseMoved` sample in top-down screen points.
    ///
    /// Returns `Some` strictly on `outside -> inside` or `inside -> outside` crossings.
    pub fn on_mouse_moved_top_down(&mut self, x: f32, y: f32) -> Option<EdgeWakeEvent> {
        let inside = self.contains_point(x, y, self.pointer_inside);
        if inside == self.pointer_inside {
            return None;
        }
        self.pointer_inside = inside;
        Some(if inside {
            EdgeWakeEvent::PointerEntered
        } else {
            EdgeWakeEvent::PointerLeft
        })
    }

    /// Processes a passive `MouseMoved` sample in AppKit bottom-up coordinates.
    pub fn on_mouse_moved_appkit(&mut self, x: f32, y: f32) -> Option<EdgeWakeEvent> {
        let (tx, ty) = appkit_point_to_top_down(self.primary_height, x, y);
        self.on_mouse_moved_top_down(tx, ty)
    }

    /// Re-evaluates the current pointer against a newly set focus shape. Returning
    /// `PointerEntered` while the cursor is already parked on the pill is what makes a
    /// click without prior movement reach Glance.
    pub fn recheck_focus_appkit(&mut self, x: f32, y: f32) -> Option<EdgeWakeEvent> {
        self.pointer_inside = false;
        self.on_mouse_moved_appkit(x, y)
    }

    /// Snapshots `NSPasteboardNameDrag.changeCount()` at `LeftMouseDown`.
    pub fn on_left_mouse_down(&mut self, drag_change_count: isize) {
        self.drag_baseline = Some(drag_change_count);
        self.content_drag_active = false;
        self.drag_inside = false;
    }

    /// Processes a `LeftMouseDragged` event in top-down screen points.
    ///
    /// `has_valid_drag_types` is evaluated at most once per drag session, strictly after
    /// `NSPasteboardNameDrag.changeCount()` increments past the `LeftMouseDown` baseline,
    /// filtering out plain text selections and window drags with zero extra IPC.
    pub fn on_left_mouse_dragged_top_down(
        &mut self,
        x: f32,
        y: f32,
        drag_change_count: isize,
        has_valid_drag_types: impl FnOnce() -> bool,
    ) -> Option<EdgeWakeEvent> {
        if !self.content_drag_active {
            let baseline = self.drag_baseline?;
            if drag_change_count == baseline {
                return None;
            }
            if has_valid_drag_types() {
                self.content_drag_active = true;
            } else {
                // Unsupported drag payload for this drag session; avoid re-querying until mouse-up.
                self.drag_baseline = Some(drag_change_count);
                return None;
            }
        }

        let inside = self.contains_point(x, y, self.drag_inside);
        if inside == self.drag_inside {
            return None;
        }
        self.drag_inside = inside;
        Some(if inside {
            EdgeWakeEvent::DragEntered
        } else {
            EdgeWakeEvent::DragLeft
        })
    }

    /// AppKit bottom-up variant of [`Self::on_left_mouse_dragged_top_down`].
    pub fn on_left_mouse_dragged_appkit(
        &mut self,
        x: f32,
        y: f32,
        drag_change_count: isize,
        has_valid_drag_types: impl FnOnce() -> bool,
    ) -> Option<EdgeWakeEvent> {
        let (tx, ty) = appkit_point_to_top_down(self.primary_height, x, y);
        self.on_left_mouse_dragged_top_down(tx, ty, drag_change_count, has_valid_drag_types)
    }

    /// Resets drag tracking on `LeftMouseUp`, emitting `DragLeft` if the drag ended inside.
    pub fn on_left_mouse_up(&mut self) -> Option<EdgeWakeEvent> {
        self.drag_baseline = None;
        self.content_drag_active = false;
        if self.drag_inside {
            self.drag_inside = false;
            Some(EdgeWakeEvent::DragLeft)
        } else {
            None
        }
    }

    fn contains_point(&self, x: f32, y: f32, already_inside: bool) -> bool {
        let rect = if let Some(focus) = self.focus_rect {
            let extra = if already_inside { 4.0 } else { 2.0 };
            Some(Rect::new(
                focus.x - extra,
                focus.y,
                focus.width + 2.0 * extra,
                focus.height + extra,
            ))
        } else if already_inside {
            self.leave_rect
        } else {
            self.wake_rect
        };
        let Some(rect) = rect else {
            return false;
        };
        x >= rect.x
            && x < rect.x + rect.width
            && y >= rect.y - Self::TOP_EDGE_TOLERANCE
            && y < rect.y + rect.height
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use glance_core::display::{DisplayGeometry, Rect};
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{ClassType, MainThreadMarker, msg_send};
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventMask, NSEventType, NSPasteboard, NSPasteboardNameDrag,
        NSPasteboardType, NSPasteboardTypeFileURL, NSPasteboardTypeString, NSPasteboardTypeURL,
    };
    use objc2_foundation::{NSArray, NSOperationQueue};

    use super::{EdgeWakeEvent, PassiveEdgeTracker};

    struct MonitorState {
        tracker: PassiveEdgeTracker,
        displays: Vec<DisplayGeometry>,
        target_display_id: Option<u32>,
        drag_pasteboard: Retained<NSPasteboard>,
        valid_drag_types: Retained<NSArray<NSPasteboardType>>,
        on_event: Rc<dyn Fn(EdgeWakeEvent)>,
        /// Live-harness only: the cursor position to use instead of `NSEvent::mouseLocation`
        /// (AppKit bottom-up points), so a synthetic pointer can be parked without moving the
        /// real cursor.
        pointer_override: Option<(f32, f32)>,
        global_token: Option<Retained<AnyObject>>,
        local_token: Option<Retained<AnyObject>>,
    }

    impl MonitorState {
        fn pointer_location(&self) -> (f32, f32) {
            if let Some((x, y)) = self.pointer_override {
                return (x, y);
            }
            let loc = NSEvent::mouseLocation();
            (loc.x as f32, loc.y as f32)
        }
    }

    fn handle_edge_event(state: &Rc<RefCell<MonitorState>>, ev: &NSEvent) {
        let kind = ev.r#type();
        let (wake_event, callback) = {
            let mut st = state.borrow_mut();
            let wake = match kind {
                NSEventType::MouseMoved => {
                    let p = NSEvent::mouseLocation();
                    st.tracker.on_mouse_moved_appkit(p.x as f32, p.y as f32)
                }
                NSEventType::LeftMouseDown => {
                    let count = st.drag_pasteboard.changeCount();
                    st.tracker.on_left_mouse_down(count);
                    None
                }
                NSEventType::LeftMouseDragged => {
                    let p = NSEvent::mouseLocation();
                    let MonitorState {
                        tracker,
                        drag_pasteboard,
                        valid_drag_types,
                        ..
                    } = &mut *st;
                    let count = drag_pasteboard.changeCount();
                    tracker.on_left_mouse_dragged_appkit(p.x as f32, p.y as f32, count, || {
                        drag_pasteboard
                            .availableTypeFromArray(valid_drag_types)
                            .is_some()
                    })
                }
                NSEventType::LeftMouseUp => st.tracker.on_left_mouse_up(),
                _ => None,
            };
            (wake, wake.map(|_| Rc::clone(&st.on_event)))
        };

        if let (Some(ev), Some(cb)) = (wake_event, callback) {
            cb(ev);
        }
    }

    /// Main-thread RAII passive global top-edge monitor (`NSEvent` global mouse/drag monitor).
    ///
    /// Unregisters its AppKit monitor token whenever disabled or dropped so zero callbacks
    /// run while the notch is expanded and zero monitor handles leak on shutdown.
    pub struct GlobalEdgeMonitor {
        state: Rc<RefCell<MonitorState>>,
    }

    impl GlobalEdgeMonitor {
        /// Creates a new passive edge monitor (initially disabled until `set_enabled(true)`).
        pub fn new(
            _mtm: MainThreadMarker,
            displays: Vec<DisplayGeometry>,
            target_display_id: Option<u32>,
            on_event: impl Fn(EdgeWakeEvent) + 'static,
        ) -> Self {
            // SAFETY: `NSPasteboardNameDrag` and the `NSPasteboardType*` symbols are static
            // AppKit string constants valid for the lifetime of the process.
            let (drag_pasteboard, valid_drag_types) = unsafe {
                let pb = NSPasteboard::pasteboardWithName(NSPasteboardNameDrag);
                let types = NSArray::from_slice(&[
                    NSPasteboardTypeFileURL,
                    NSPasteboardTypeURL,
                    NSPasteboardTypeString,
                ]);
                (pb, types)
            };

            let tracker = PassiveEdgeTracker::new(&displays, target_display_id);
            let state = Rc::new(RefCell::new(MonitorState {
                tracker,
                displays,
                target_display_id,
                drag_pasteboard,
                valid_drag_types,
                on_event: Rc::new(on_event),
                pointer_override: None,
                global_token: None,
                local_token: None,
            }));

            Self { state }
        }

        pub fn is_enabled(&self) -> bool {
            let state = self.state.borrow();
            state.global_token.is_some() || state.local_token.is_some()
        }

        /// The exact compact-pill focus rect currently driving hover, if any.
        pub fn focus_rect(&self) -> Option<Rect> {
            self.state.borrow().tracker.focus_rect()
        }

        /// Whether the tracker last saw the pointer inside the active shape.
        pub fn pointer_inside(&self) -> bool {
            self.state.borrow().tracker.pointer_inside()
        }

        /// Test seam: routes one AppKit mouse sample through the exact passive tracker and
        /// callback the global monitor uses. A disabled monitor stays inert, proving the
        /// hover path is armed rather than bypassing it.
        pub fn inject_mouse_moved_appkit(&self, x: f32, y: f32) {
            let (wake_event, callback) = {
                let mut state = self.state.borrow_mut();
                if state.global_token.is_none() && state.local_token.is_none() {
                    return;
                }
                let wake = state.tracker.on_mouse_moved_appkit(x, y);
                (wake, wake.map(|_| Rc::clone(&state.on_event)))
            };
            if let (Some(event), Some(callback)) = (wake_event, callback) {
                callback(event);
            }
        }

        /// Test seam: park a synthetic cursor in top-down screen points so subsequent
        /// `set_focus_rect`/`set_enabled` rechecks use it instead of the real pointer.
        pub fn park_test_pointer_top_down(&self, x: f32, y: f32) {
            let mut state = self.state.borrow_mut();
            let height = state.tracker.primary_height();
            state.pointer_override = Some((x, height - y));
        }

        /// Test seam in top-down screen points, the coordinate space live tests use.
        pub fn inject_mouse_moved_top_down(&self, x: f32, y: f32) {
            self.park_test_pointer_top_down(x, y);
            let (wake_event, callback) = {
                let mut state = self.state.borrow_mut();
                if state.global_token.is_none() && state.local_token.is_none() {
                    return;
                }
                let wake = state.tracker.on_mouse_moved_top_down(x, y);
                (wake, wake.map(|_| Rc::clone(&state.on_event)))
            };
            if let (Some(event), Some(callback)) = (wake_event, callback) {
                callback(event);
            }
        }

        pub fn set_displays(&self, displays: Vec<DisplayGeometry>) {
            let mut state = self.state.borrow_mut();
            let target = state.target_display_id;
            state.tracker.set_displays(&displays, target);
            let armed_inside = if state.global_token.is_some() || state.local_token.is_some() {
                let (x, y) = state.pointer_location();
                Some(state.tracker.sync_initial_pointer_appkit(x, y))
            } else {
                None
            };
            state.displays = displays;
            drop(state);
            if let Some(pointer_inside) = armed_inside {
                self.announce_armed(pointer_inside);
            }
        }

        /// Restricts passive hover (and the click-through boundary) to the compact pill's
        /// exact visible shape while it is shown. `None` restores the top-edge notch band.
        pub fn set_focus_rect(&self, focus: Option<Rect>) {
            let mut state = self.state.borrow_mut();
            state.tracker.set_focus_rect(focus);
            let event = if state.global_token.is_some() || state.local_token.is_some() {
                let (x, y) = state.pointer_location();
                // A focus change is a tracking re-arm: report the current inside state so a
                // parked cursor still arms the reveal and an outside cursor clears any
                // deliberate-dismissal fence. `recheck_focus_appkit` alone only reported
                // entry, leaving both the machine's hover state and the fence stale.
                let pointer_inside = state.tracker.sync_focus_pointer_appkit(x, y);
                Some(EdgeWakeEvent::Armed { pointer_inside })
            } else {
                None
            };
            let callback = Rc::clone(&state.on_event);
            drop(state);
            if let Some(event) = event {
                callback(event);
            }
        }

        pub fn set_target_display(&self, display_id: Option<u32>) {
            let mut state = self.state.borrow_mut();
            state.target_display_id = display_id;
            let displays = state.displays.clone();
            state.tracker.set_displays(&displays, display_id);
            let armed_inside = if state.global_token.is_some() || state.local_token.is_some() {
                let (x, y) = state.pointer_location();
                Some(state.tracker.sync_initial_pointer_appkit(x, y))
            } else {
                None
            };
            drop(state);
            if let Some(pointer_inside) = armed_inside {
                self.announce_armed(pointer_inside);
            }
        }

        /// Enables or disables the AppKit global/local mouse monitors cleanly.
        pub fn set_enabled(&self, enabled: bool) {
            if enabled {
                if self.is_enabled() {
                    return;
                }
                let pointer_inside = {
                    let mut state = self.state.borrow_mut();
                    let (x, y) = state.pointer_location();
                    state.tracker.sync_initial_pointer_appkit(x, y)
                };

                let state = Rc::clone(&self.state);
                let block = crate::objc_guard::guarded_block1(
                    "hover.global_monitor",
                    move |event: NonNull<NSEvent>| {
                        // SAFETY: AppKit invokes the global monitor block on the main thread
                        // with a valid, non-null `NSEvent` reference for the call duration.
                        let ev = unsafe { event.as_ref() };
                        handle_edge_event(&state, ev);
                    },
                );

                let mask = NSEventMask::MouseMoved
                    | NSEventMask::LeftMouseDown
                    | NSEventMask::LeftMouseDragged
                    | NSEventMask::LeftMouseUp;

                let global_token =
                    NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block);

                let local_state = Rc::clone(&self.state);
                let local_block = crate::objc_guard::guarded_block1_ret(
                    "hover.local_monitor",
                    |event: *mut NSEvent| event,
                    move |event: *mut NSEvent| -> *mut NSEvent {
                        // SAFETY: AppKit passes a valid NSEvent to the local monitor on the main thread.
                        if let Some(ev) = unsafe { event.as_ref() } {
                            handle_edge_event(&local_state, ev);
                        }
                        event
                    },
                );
                // SAFETY: installed on the main thread; the block always returns the event unmodified.
                let local_token: Option<Retained<AnyObject>> = unsafe {
                    msg_send![
                        NSEvent::class(),
                        addLocalMonitorForEventsMatchingMask: mask,
                        handler: &*local_block
                    ]
                };

                {
                    let mut st = self.state.borrow_mut();
                    st.global_token = global_token;
                    st.local_token = local_token;
                }
                self.announce_armed(pointer_inside);
            } else {
                let (global_token, local_token) = {
                    let mut st = self.state.borrow_mut();
                    (st.global_token.take(), st.local_token.take())
                };
                // SAFETY: both tokens were returned by the monitor add methods above and are
                // removed exactly once while no `MonitorState` borrow is held.
                unsafe {
                    if let Some(token) = global_token.as_ref() {
                        NSEvent::removeMonitor(token);
                    }
                    if let Some(token) = local_token.as_ref() {
                        NSEvent::removeMonitor(token);
                    }
                }
            }
        }

        fn announce_armed(&self, pointer_inside: bool) {
            let callback = {
                let state = self.state.borrow();
                Rc::clone(&state.on_event)
            };
            callback(EdgeWakeEvent::Armed { pointer_inside });
        }
    }

    impl Drop for GlobalEdgeMonitor {
        fn drop(&mut self) {
            self.set_enabled(false);
        }
    }

    /// Test seam: run one pointer delivery on the main queue, after the caller's current Rune
    /// state borrow ends. This mirrors an AppKit monitor callback without moving the cursor.
    pub fn schedule_injected_pointer(deliver: impl Fn(f32, f32) + 'static, x: f32, y: f32) {
        let block =
            crate::objc_guard::guarded_block0("hover.schedule_injected_pointer", move || {
                deliver(x, y)
            });
        // SAFETY: the main queue is process-wide and the block is a valid `block2` closure;
        // AppKit copies it for the queued operation.
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }

    /// Convenience main-thread installer so `objc2` types never leak across the crate seam.
    pub fn install_passive_edge_monitor(
        displays: Vec<DisplayGeometry>,
        target_display_id: Option<u32>,
        on_event: impl Fn(EdgeWakeEvent) + 'static,
    ) -> Option<GlobalEdgeMonitor> {
        MainThreadMarker::new()
            .map(|mtm| GlobalEdgeMonitor::new(mtm, displays, target_display_id, on_event))
    }

    /// Resigns key-window status from Glance's non-activating overlay panel when collapsing
    /// into Warm Dormant so keyboard events immediately return to the user's active app.
    pub fn resign_key_window() {
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            if let Some(win) = app.keyWindow() {
                win.resignKeyWindow();
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    GlobalEdgeMonitor, install_passive_edge_monitor, resign_key_window, schedule_injected_pointer,
};

#[cfg(not(target_os = "macos"))]
pub fn resign_key_window() {}

#[cfg(not(target_os = "macos"))]
pub fn schedule_injected_pointer(_deliver: impl Fn(f32, f32) + 'static, _x: f32, _y: f32) {}
