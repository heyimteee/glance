//! Single passive macOS input hub for pointer presence and drag-content filtering.
//!
//! One always-on pair of `NSEvent` monitors (global + local) feeds the pure
//! [`glance_core::presence::PresenceState`] reducer. The hub owns the pointer-presence state
//! machine, display-derived wake/leave shapes and the shell-published focus shape; callers
//! consume strictly boundary-crossing [`PresenceSignal`]s.

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use glance_core::display::{DisplayGeometry, appkit_point_to_top_down};
    use glance_core::presence::{PresenceEvent, PresenceSignal, PresenceState, ShapeSet};
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{ClassType, MainThreadMarker, msg_send};
    use objc2_app_kit::{
        NSEvent, NSEventMask, NSEventType, NSPasteboard, NSPasteboardNameDrag, NSPasteboardType,
        NSPasteboardTypeFileURL, NSPasteboardTypeString, NSPasteboardTypeURL,
    };
    use objc2_foundation::NSArray;

    fn primary_height(displays: &[DisplayGeometry]) -> f32 {
        displays
            .iter()
            .find(|display| display.is_primary)
            .or_else(|| displays.first())
            .map_or(0.0, |display| display.frame.height)
    }

    fn shapes_for_displays(displays: &[DisplayGeometry]) -> ShapeSet {
        let active = displays
            .iter()
            .find(|display| display.is_primary)
            .or_else(|| displays.first());
        ShapeSet {
            wake: active.map(DisplayGeometry::top_edge_wake_rect),
            leave: active.map(DisplayGeometry::top_edge_hysteresis_rect),
            focus: None,
        }
    }

    struct HubState {
        presence: PresenceState,
        displays: Vec<DisplayGeometry>,
        primary_height: f32,
        drag_pasteboard: Retained<NSPasteboard>,
        valid_drag_types: Retained<NSArray<NSPasteboardType>>,
        on_signal: Rc<dyn Fn(PresenceSignal)>,
        global_token: Option<Retained<AnyObject>>,
        local_token: Option<Retained<AnyObject>>,
    }

    fn dispatch_signal(state: &Rc<RefCell<HubState>>, signal: PresenceSignal) {
        if signal == PresenceSignal::None {
            return;
        }
        let callback = {
            let st = state.borrow();
            Rc::clone(&st.on_signal)
        };
        callback(signal);
    }

    fn handle_event(state: &Rc<RefCell<HubState>>, event: &NSEvent) {
        let kind = event.r#type();
        let signal = {
            let mut st = state.borrow_mut();
            match kind {
                NSEventType::MouseMoved => {
                    let loc = NSEvent::mouseLocation();
                    let (x, y) =
                        appkit_point_to_top_down(st.primary_height, loc.x as f32, loc.y as f32);
                    st.presence.step(PresenceEvent::Moved { x, y })
                }
                NSEventType::LeftMouseDown => {
                    let count = st.drag_pasteboard.changeCount();
                    st.presence.step(PresenceEvent::LeftMouseDown {
                        drag_change_count: count,
                    })
                }
                NSEventType::LeftMouseDragged => {
                    let loc = NSEvent::mouseLocation();
                    let (x, y) =
                        appkit_point_to_top_down(st.primary_height, loc.x as f32, loc.y as f32);
                    let HubState {
                        presence,
                        drag_pasteboard,
                        valid_drag_types,
                        ..
                    } = &mut *st;
                    let count = drag_pasteboard.changeCount();
                    let has_valid_drag_types = if presence.should_query_drag_types(count) {
                        drag_pasteboard
                            .availableTypeFromArray(valid_drag_types)
                            .is_some()
                    } else {
                        false
                    };
                    presence.step(PresenceEvent::LeftMouseDragged {
                        x,
                        y,
                        drag_change_count: count,
                        has_valid_drag_types,
                    })
                }
                NSEventType::LeftMouseUp => st.presence.step(PresenceEvent::LeftMouseUp),
                _ => PresenceSignal::None,
            }
        };
        dispatch_signal(state, signal);
    }

    /// Main-thread passive input hub owning one global + local `NSEvent` monitor pair.
    pub struct InputHub {
        state: Rc<RefCell<HubState>>,
    }

    impl InputHub {
        /// Installs the hub on the main thread. Returns `None` off the main thread.
        pub fn install(
            displays: Vec<DisplayGeometry>,
            on_signal: impl Fn(PresenceSignal) + 'static,
        ) -> Option<Self> {
            MainThreadMarker::new().map(|mtm| Self::new(mtm, displays, on_signal))
        }

        /// Creates the hub and installs its passive event monitors unconditionally.
        pub fn new(
            _mtm: MainThreadMarker,
            displays: Vec<DisplayGeometry>,
            on_signal: impl Fn(PresenceSignal) + 'static,
        ) -> Self {
            // SAFETY: `NSPasteboardNameDrag` and the `NSPasteboardType*` symbols are static
            // AppKit string constants valid for the lifetime of the process.
            let (drag_pasteboard, valid_drag_types) = unsafe {
                let pasteboard = NSPasteboard::pasteboardWithName(NSPasteboardNameDrag);
                let types = NSArray::from_slice(&[
                    NSPasteboardTypeFileURL,
                    NSPasteboardTypeURL,
                    NSPasteboardTypeString,
                ]);
                (pasteboard, types)
            };

            let mut presence = PresenceState::new();
            presence.step(PresenceEvent::ShapesChanged(shapes_for_displays(&displays)));
            let height = primary_height(&displays);
            let state = Rc::new(RefCell::new(HubState {
                presence,
                displays,
                primary_height: height,
                drag_pasteboard,
                valid_drag_types,
                on_signal: Rc::new(on_signal),
                global_token: None,
                local_token: None,
            }));

            let global_state = Rc::clone(&state);
            let global_block = crate::objc_guard::guarded_block1(
                "input_hub.global_monitor",
                move |event: NonNull<NSEvent>| {
                    // SAFETY: AppKit invokes the global monitor block on the main thread with
                    // a valid, non-null `NSEvent` reference for the call duration.
                    let event = unsafe { event.as_ref() };
                    handle_event(&global_state, event);
                },
            );

            let mask = NSEventMask::MouseMoved
                | NSEventMask::LeftMouseDown
                | NSEventMask::LeftMouseDragged
                | NSEventMask::LeftMouseUp;
            let global_token =
                NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global_block);

            let local_state = Rc::clone(&state);
            let local_block = crate::objc_guard::guarded_block1_ret(
                "input_hub.local_monitor",
                |event: *mut NSEvent| event,
                move |event: *mut NSEvent| -> *mut NSEvent {
                    // SAFETY: AppKit passes a valid `NSEvent` to the local monitor on the main
                    // thread; the event is returned unmodified.
                    if let Some(event) = unsafe { event.as_ref() } {
                        handle_event(&local_state, event);
                    }
                    event
                },
            );
            // SAFETY: installed on the main thread; the block always returns the event
            // unmodified.
            let local_token: Option<Retained<AnyObject>> = unsafe {
                msg_send![
                    NSEvent::class(),
                    addLocalMonitorForEventsMatchingMask: mask,
                    handler: &*local_block
                ]
            };

            {
                let mut st = state.borrow_mut();
                st.global_token = global_token;
                st.local_token = local_token;
            }
            Self { state }
        }

        /// Publishes the shell's current exact shapes (wake/leave/focus).
        ///
        /// `set_shapes` is an explicit full replacement, including clearing focus when
        /// `shapes.focus` is `None`, unlike an unattended display notification.
        pub fn set_shapes(&self, shapes: ShapeSet) {
            let mut st = self.state.borrow_mut();
            st.presence.set_focus(shapes.focus);
            st.presence.step(PresenceEvent::ShapesChanged(shapes));
        }

        /// Updates cached display geometry and re-derives the wake/leave shapes while
        /// preserving any shell-published compact-pill focus shape.
        pub fn update_displays(&self, displays: Vec<DisplayGeometry>) {
            let mut st = self.state.borrow_mut();
            st.primary_height = primary_height(&displays);
            let shapes = shapes_for_displays(&displays);
            st.presence.step(PresenceEvent::ShapesChanged(shapes));
            st.displays = displays;
        }

        /// Synchronises initial pointer state from AppKit bottom-up screen points (as returned
        /// by `NSEvent::mouseLocation`). Returns whether the pointer starts inside.
        pub fn sync_initial_pointer(&self, x: f32, y: f32) -> bool {
            let mut st = self.state.borrow_mut();
            let (tx, ty) = appkit_point_to_top_down(st.primary_height, x, y);
            st.presence.sync_initial_pointer(tx, ty)
        }

        /// Snapshot of the one pure pointer-presence state machine.
        pub fn presence(&self) -> PresenceState {
            self.state.borrow().presence.clone()
        }

        /// Cached display geometry.
        pub fn displays(&self) -> Vec<DisplayGeometry> {
            self.state.borrow().displays.clone()
        }
    }

    impl Drop for InputHub {
        fn drop(&mut self) {
            let (global_token, local_token) = {
                let mut st = self.state.borrow_mut();
                (st.global_token.take(), st.local_token.take())
            };
            // SAFETY: both tokens were returned by the monitor add methods above and are
            // removed exactly once while no `HubState` borrow is held.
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
}

#[cfg(target_os = "macos")]
pub use imp::InputHub;
