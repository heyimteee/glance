//! Native window movement seams used by Glance's borderless Settings window.
//!
//! AppKit starts a borderless `NSWindow` as non-movable, so Rune's `.window_drag()` regions
//! cannot move it reliably. The Settings window is explicitly made movable (and
//! movable-by-background) when its native window is created, while Rune's drag-region scoping
//! keeps ordinary content clicks working. Zero polling and zero retained state.

/// Centers a `size` rectangle inside `display` (both in points, bottom-left origin).
///
/// Used for the lazy AirDrop/Share host window, so the system sheet opens in the middle of the
/// display instead of clinging to the notch.
pub fn centered_origin(display: (f64, f64, f64, f64), size: (f64, f64)) -> (f64, f64) {
    let (x, y, w, h) = display;
    let (sw, sh) = (size.0.max(0.0), size.1.max(0.0));
    (x + (w - sw) * 0.5, y + (h - sh) * 0.5)
}

/// Converts a screen-space AppKit point `(cx, cy)` to window-local AppKit coordinates
/// `(wx, wy)` (bottom-left origin) when the cursor lies inside `frame = (x, y, w, h)`.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn window_local_point(cursor: (f64, f64), frame: (f64, f64, f64, f64)) -> Option<(f64, f64)> {
    let (cx, cy) = cursor;
    let (fx, fy, fw, fh) = frame;
    if fw <= 0.0 || fh <= 0.0 {
        return None;
    }
    let wx = cx - fx;
    let wy = cy - fy;
    (wx >= 0.0 && wy >= 0.0 && wx < fw && wy < fh).then_some((wx, wy))
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::CString;
    use std::sync::OnceLock;

    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder};
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWindow,
    };
    use objc2_foundation::{NSOperationQueue, NSPoint, NSRect, NSString};

    fn resolve_window(
        mtm: MainThreadMarker,
        window_number: Option<u32>,
    ) -> Option<Retained<NSWindow>> {
        let app = NSApplication::sharedApplication(mtm);
        // Never fall back to the key window: that could be the notch overlay. The Settings
        // native number is published before `App::on_window` runs.
        window_number.and_then(|number| app.windowWithWindowNumber(number as isize))
    }

    /// Explicitly makes `window` movable and movable by its background.
    ///
    /// AppKit's borderless windows default to `movable == false`, which makes
    /// `performWindowDragWithEvent:` a no-op. Idempotent and safe to call on every creation.
    pub fn enable_window_movement(window: &NSWindow) {
        window.setMovable(true);
        window.setMovableByWindowBackground(true);
    }

    /// Enables native movement for the window with `window_number`. Returns whether the window
    /// was found; a missing number never falls back to an unrelated window.
    pub fn enable_settings_window_movement(window_number: Option<u32>) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(window) = resolve_window(mtm, window_number) else {
            return false;
        };
        enable_window_movement(&window);
        true
    }

    /// Reads `(isMovable, isMovableByWindowBackground)` for a live window; `None` when it is gone.
    pub fn window_movement_flags(window_number: Option<u32>) -> Option<(bool, bool)> {
        let mtm = MainThreadMarker::new()?;
        let window = resolve_window(mtm, window_number)?;
        Some((window.isMovable(), window.isMovableByWindowBackground()))
    }

    /// The live window frame `(x, y, w, h)` in AppKit points; `None` when it is gone.
    pub fn window_frame(window_number: Option<u32>) -> Option<(f64, f64, f64, f64)> {
        let mtm = MainThreadMarker::new()?;
        let window = resolve_window(mtm, window_number)?;
        Some(frame_rect(&window))
    }

    /// Moves the live window by `(dx, dy)` AppKit points, returning its new frame.
    ///
    /// A synthetic geometry proof for the release/live harness; user drags go through AppKit's
    /// native `performWindowDragWithEvent:` path.
    pub fn move_window_by(
        window_number: Option<u32>,
        dx: f64,
        dy: f64,
    ) -> Option<(f64, f64, f64, f64)> {
        let mtm = MainThreadMarker::new()?;
        let window = resolve_window(mtm, window_number)?;
        let rect = window.frame();
        window.setFrameOrigin(NSPoint::new(rect.origin.x + dx, rect.origin.y + dy));
        Some(frame_rect(&window))
    }

    /// Captures one on-screen window through the compositor (`CGWindowListCreateImage`).
    ///
    /// Live-test only: this is the real rendered window, not a forced view redraw. Returns
    /// `false` when macOS denies the image (for example, missing Screen Recording TCC).
    #[allow(deprecated)]
    pub fn capture_window_png(window_number: u32, path: &str) -> bool {
        use objc2::AllocAnyThread;
        use objc2::runtime::AnyObject;
        use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey};
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        use objc2_core_graphics::{
            CGWindowImageOption, CGWindowListCreateImage, CGWindowListOption,
        };
        use objc2_foundation::{NSDictionary, NSString};

        let Some(image) = CGWindowListCreateImage(
            CGRect::new(CGPoint::ZERO, CGSize::ZERO),
            CGWindowListOption::OptionIncludingWindow,
            window_number,
            CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
        ) else {
            return false;
        };
        let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
        let properties: objc2::rc::Retained<NSDictionary<NSBitmapImageRepPropertyKey, AnyObject>> =
            NSDictionary::new();
        // SAFETY: `rep` is a live bitmap representation; PNG encoding is a normal AppKit call.
        let Some(data) = (unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
        }) else {
            return false;
        };
        data.writeToFile_atomically(&NSString::from_str(path), true)
    }

    fn frame_rect(window: &NSWindow) -> (f64, f64, f64, f64) {
        let NSRect { origin, size } = window.frame();
        (origin.x, origin.y, size.width, size.height)
    }

    /// Observable state of the live overlay window, for the live parity suite.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct OverlayWindowStatus {
        pub frame: (f64, f64, f64, f64),
        pub visible: bool,
        pub alpha: f64,
        pub ignores_mouse: bool,
        pub is_key: bool,
    }

    /// Main screen `visibleFrame` origin (Dock/menu-bar aware), for harness placement checks.
    pub fn main_screen_visible_origin() -> Option<(f64, f64)> {
        let mtm = MainThreadMarker::new()?;
        let screen = objc2_app_kit::NSScreen::mainScreen(mtm)?;
        let frame = screen.visibleFrame();
        Some((frame.origin.x, frame.origin.y))
    }

    /// Deactivates Glance if a synthetic event or a background Settings open activated it.
    pub fn deactivate_glance() {
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).deactivate();
        }
    }

    /// Reads the overlay window's frame/visibility/alpha/input state. `None` when parked.
    pub fn overlay_window_status(window_number: Option<u32>) -> Option<OverlayWindowStatus> {
        let mtm = MainThreadMarker::new()?;
        let window = resolve_window(mtm, window_number)?;
        Some(OverlayWindowStatus {
            frame: frame_rect(&window),
            visible: window.isVisible(),
            alpha: window.alphaValue(),
            ignores_mouse: window.ignoresMouseEvents(),
            is_key: window.isKeyWindow(),
        })
    }

    /// Synthetic in-process mouse event kinds used by the live E2E harness.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OverlayMouseKind {
        Moved,
        Entered,
        Exited,
        Down,
        Up,
        Dragged,
    }

    fn event_type(kind: OverlayMouseKind) -> NSEventType {
        match kind {
            OverlayMouseKind::Moved => NSEventType::MouseMoved,
            OverlayMouseKind::Entered => NSEventType::MouseEntered,
            OverlayMouseKind::Exited => NSEventType::MouseExited,
            OverlayMouseKind::Down => NSEventType::LeftMouseDown,
            OverlayMouseKind::Up => NSEventType::LeftMouseUp,
            OverlayMouseKind::Dragged => NSEventType::LeftMouseDragged,
        }
    }

    /// Delivers a synthesized `NSEvent` to the overlay's content view in process.
    ///
    /// This never posts to the global event stream and never moves the real cursor; the event
    /// exists only inside this process, exactly as a test harness would hand it to AppKit.
    pub fn send_overlay_mouse(
        window_number: Option<u32>,
        kind: OverlayMouseKind,
        x: f64,
        y: f64,
        clicks: isize,
    ) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(window) = resolve_window(mtm, window_number) else {
            return false;
        };
        let Some(view) = window.contentView() else {
            return false;
        };
        let height = view.bounds().size.height;
        let location = NSPoint::new(x, if view.isFlipped() { y } else { height - y });
        let event = match kind {
            OverlayMouseKind::Entered | OverlayMouseKind::Exited => {
                // Tracking events must use AppKit's enter/exit factory; `mouseEventWithType:`
                // raises NSException for these event types.
                // SAFETY: type is a valid enter/exit type and the remaining arguments are the
                // documented neutral values; the returned event is retained for this call.
                unsafe {
                    NSEvent::enterExitEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_trackingNumber_userData(
                        event_type(kind),
                        location,
                        NSEventModifierFlags::empty(),
                        0.0,
                        window.windowNumber(),
                        None,
                        0,
                        0,
                        std::ptr::null_mut(),
                    )
                }
            }
            _ => NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                event_type(kind),
                location,
                NSEventModifierFlags::empty(),
                0.0,
                window.windowNumber(),
                None,
                0,
                clicks.max(1),
                1.0,
            ),
        };
        let Some(event) = event else {
            return false;
        };
        let event = &*event;
        // SAFETY: `event` is a live NSEvent and `view` is the overlay content view; the
        // responder methods take one object argument and return void.
        unsafe {
            let _: () = match kind {
                OverlayMouseKind::Moved => objc2::msg_send![&view, mouseMoved: event],
                OverlayMouseKind::Entered => objc2::msg_send![&view, mouseEntered: event],
                OverlayMouseKind::Exited => objc2::msg_send![&view, mouseExited: event],
                OverlayMouseKind::Down => objc2::msg_send![&view, mouseDown: event],
                OverlayMouseKind::Up => objc2::msg_send![&view, mouseUp: event],
                OverlayMouseKind::Dragged => objc2::msg_send![&view, mouseDragged: event],
            };
        }
        true
    }

    /// Modifiers for a synthesized overlay key event.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct OverlayKeyModifiers {
        pub command: bool,
        pub shift: bool,
        pub alt: bool,
        pub ctrl: bool,
    }

    /// Schedules a synthetic mouse event on the main queue, after the current overlay state
    /// borrow is released. Tracking callbacks (`mouseEntered:`/`mouseExited:`) must never run
    /// re-entrantly inside a state update; AppKit would otherwise re-enter Rune's state borrow.
    pub fn schedule_overlay_mouse(
        window_number: Option<u32>,
        kind: OverlayMouseKind,
        x: f64,
        y: f64,
        clicks: isize,
    ) {
        let Some(_mtm) = MainThreadMarker::new() else {
            return;
        };
        let block = crate::objc_guard::guarded_block0("window.schedule_overlay_mouse", move || {
            let _ = send_overlay_mouse(window_number, kind, x, y, clicks);
        });
        // SAFETY: the main NSOperationQueue is process-wide and the block is a valid
        // `block2` closure; AppKit copies it for the queued operation.
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }

    /// Re-delivers the live cursor position as a single in-process `mouseMoved:` event when the
    /// cursor is still inside the overlay window's frame.
    ///
    /// Called after `NSWindowDidResignKeyNotification` (for example, switching from Shelf back to
    /// Now resigns the nonactivating panel's key status): Rune clears `pointer.pos` and queues a
    /// hover leave on focus loss, while macOS's overlay pointer sampler caches the unchanged
    /// cursor position and never re-emits a move while the pointer stays stationary. Re-delivering
    /// the real cursor position restores Rune's hover state without moving the OS cursor and
    /// leaves genuine pointer-leave untouched when the cursor is outside the overlay.
    pub fn resync_overlay_pointer_if_inside(window_number: Option<u32>) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(window) = resolve_window(mtm, window_number) else {
            return false;
        };
        if !window.isVisible() {
            return false;
        }
        let Some(view) = window.contentView() else {
            return false;
        };
        let cursor = NSEvent::mouseLocation();
        let frame = window.frame();
        let Some((wx, wy)) = super::window_local_point(
            (cursor.x, cursor.y),
            (
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height,
            ),
        ) else {
            return false;
        };
        let location = NSPoint::new(wx, wy);
        let modifiers = NSEvent::modifierFlags_class();
        let Some(event) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::MouseMoved,
            location,
            modifiers,
            0.0,
            window.windowNumber(),
            None,
            0,
            0,
            0.0,
        ) else {
            return false;
        };
        // SAFETY: `event` is a live `NSEvent` and `view` is the overlay content view; `mouseMoved:`
        // takes one object argument and returns void on the main thread.
        unsafe {
            let _: () = objc2::msg_send![&view, mouseMoved: &*event];
        }
        true
    }

    /// Schedules [`resync_overlay_pointer_if_inside`] on the main queue after the current Rune
    /// state borrow ends, guarded by `should_run` so a concurrent collapse never re-syncs.
    pub fn schedule_resync_overlay_pointer(
        window_number: Option<u32>,
        should_run: impl Fn() -> bool + 'static,
    ) {
        let Some(_mtm) = MainThreadMarker::new() else {
            return;
        };
        let block = crate::objc_guard::guarded_block0("window.resync_overlay_pointer", move || {
            if should_run() {
                let _ = resync_overlay_pointer_if_inside(window_number);
            }
        });
        // SAFETY: the main NSOperationQueue is process-wide and `block` is a valid `block2`
        // closure; AppKit copies it for the queued operation.
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }

    /// Delivers a synthesized key event to the overlay content view in process.
    pub fn send_overlay_key(
        window_number: Option<u32>,
        key_code: u16,
        characters: &str,
        modifiers: OverlayKeyModifiers,
        down: bool,
    ) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(window) = resolve_window(mtm, window_number) else {
            return false;
        };
        let Some(view) = window.contentView() else {
            return false;
        };
        let mut flags = NSEventModifierFlags::empty();
        if modifiers.command {
            flags |= NSEventModifierFlags::Command;
        }
        if modifiers.shift {
            flags |= NSEventModifierFlags::Shift;
        }
        if modifiers.alt {
            flags |= NSEventModifierFlags::Option;
        }
        if modifiers.ctrl {
            flags |= NSEventModifierFlags::Control;
        }
        let text = NSString::from_str(characters);
        let Some(event) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            if down { NSEventType::KeyDown } else { NSEventType::KeyUp },
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            window.windowNumber(),
            None,
            &text,
            &text,
            false,
            key_code,
        ) else {
            return false;
        };
        let event = &*event;
        // SAFETY: `event` is a live NSEvent and `view` is the overlay content view; keyDown:/
        // keyUp: take one object argument and return void.
        unsafe {
            let _: () = if down {
                objc2::msg_send![&view, keyDown: event]
            } else {
                objc2::msg_send![&view, keyUp: event]
            };
        }
        true
    }

    /// The overlay's content view, the object AppKit asks `acceptsFirstMouse:`.
    fn overlay_content_view(window_number: Option<u32>) -> Option<Retained<NSView>> {
        let mtm = MainThreadMarker::new()?;
        resolve_window(mtm, window_number)?.contentView()
    }

    /// Runtime subclass state for the first-mouse pin: `(subclass, superclass)`.
    /// Registered once per process.
    static FIRST_MOUSE_CLASS: OnceLock<(&'static AnyClass, &'static AnyClass)> = OnceLock::new();

    /// `-[NSView acceptsFirstMouse:]` override that always delivers the first click.
    ///
    /// `Bool` is the platform `BOOL`, matching winit's method encoding on Apple Silicon.
    extern "C-unwind" fn accepts_first_mouse(
        _view: &AnyObject,
        _cmd: objc2::runtime::Sel,
        _event: &AnyObject,
    ) -> Bool {
        Bool::YES
    }

    /// `-[NSView acceptsFirstResponder]` override refusing first responder (#184,
    /// REG-T184-2). The overlay content view is winit's `NSTextInputClient`; letting it
    /// become first responder in the key panel activated a text input context and
    /// spawned `AutoFill (Glance)` (see `glance_core::autofill`). Key input reaches the
    /// view through the panel forwarding installed by [`pin_overlay_key_forwarding`].
    extern "C-unwind" fn refuses_first_responder(
        _view: &AnyObject,
        _cmd: objc2::runtime::Sel,
    ) -> Bool {
        if glance_core::autofill::overlay_view_accepts_first_responder() {
            Bool::YES
        } else {
            Bool::NO
        }
    }

    fn first_mouse_subclass(superclass: &'static AnyClass) -> Option<&'static AnyClass> {
        if let Some((class, pinned_superclass)) = FIRST_MOUSE_CLASS.get() {
            // Never apply a subclass built for another superclass: `set_class` would be UB.
            return std::ptr::eq(*pinned_superclass, superclass).then_some(*class);
        }
        let name = CString::new(format!(
            "GlanceFirstMouse{}",
            superclass.name().to_string_lossy()
        ))
        .ok()?;
        let mut builder = ClassBuilder::new(&name, superclass)?;
        // SAFETY: `acceptsFirstMouse:` takes one object argument and returns `BOOL`; the
        // subclass adds no ivars, so the instance layout is unchanged.
        unsafe {
            builder.add_method(
                objc2::sel!(acceptsFirstMouse:),
                accepts_first_mouse as extern "C-unwind" fn(_, _, _) -> _,
            );
            builder.add_method(
                objc2::sel!(acceptsFirstResponder),
                refuses_first_responder as extern "C-unwind" fn(_, _) -> _,
            );
        }
        let class = builder.register();
        if FIRST_MOUSE_CLASS.set((class, superclass)).is_err() {
            // Another caller registered the same subclass between the get and the set.
        }
        FIRST_MOUSE_CLASS.get().map(|(class, _)| *class)
    }

    /// Pins `acceptsFirstMouse` to true on the overlay's content view.
    ///
    /// Rune's winit view already defaults to true, but the first media click while Glance is
    /// inactive is an acceptance criterion, so Glance pins it explicitly instead of relying on
    /// a dependency default. The same subclass instance also refuses first responder
    /// (#184, REG-T184-2): the view implements `NSTextInputClient`, so becoming first
    /// responder in the key panel activated a text input context and spawned the
    /// `AutoFill (Glance)` helper. The runtime subclass is scoped to the overlay view
    /// (Settings keeps native first-click and first-responder behavior) and adds no
    /// ivars. Returns whether the pin holds.
    pub fn pin_overlay_first_mouse(window_number: Option<u32>) -> bool {
        let Some(view) = overlay_content_view(window_number) else {
            return false;
        };
        let current = view.class();
        if let Some((class, superclass)) = FIRST_MOUSE_CLASS.get() {
            if std::ptr::eq(*class, current) {
                return true;
            }
            if !std::ptr::eq(*superclass, current) {
                return false;
            }
        }
        let Some(class) = first_mouse_subclass(current) else {
            return false;
        };
        // SAFETY: `class` is a runtime subclass of the view's current class with no extra
        // ivars and a compatible `acceptsFirstMouse:` override; see `AnyObject::set_class`.
        unsafe {
            AnyObject::set_class(&view, class);
        }
        true
    }

    /// Whether the overlay's content view carries the explicit first-mouse pin.
    pub fn overlay_first_mouse_pinned(window_number: Option<u32>) -> bool {
        let Some(view) = overlay_content_view(window_number) else {
            return false;
        };
        FIRST_MOUSE_CLASS
            .get()
            .is_some_and(|(class, _)| std::ptr::eq(*class, view.class()))
    }

    /// Runtime subclass state for the panel key forwarding: `(subclass, superclass)`.
    /// Registered once per process.
    static PANEL_KEY_CLASS: OnceLock<(&'static AnyClass, &'static AnyClass)> = OnceLock::new();

    /// Forwards one key event from the key panel to its content view (#184, REG-T184-2).
    fn forward_panel_key(panel: &AnyObject, forward: impl Fn(&AnyObject)) {
        // SAFETY: `contentView` is a plain readback on the main thread returning a live view
        // or null while the panel has no content view; forwarding sends one object argument.
        let view: *mut AnyObject = unsafe { objc2::msg_send![panel, contentView] };
        if view.is_null() {
            return;
        }
        // SAFETY: `view` was just checked non-null and is retained by the panel's contentView.
        forward(unsafe { &*view });
    }

    extern "C-unwind" fn panel_key_down(
        panel: &AnyObject,
        _cmd: objc2::runtime::Sel,
        event: &AnyObject,
    ) {
        crate::objc_guard::guarded_void("overlay_panel_key_down", || {
            forward_panel_key(panel, |view| {
                // SAFETY: `keyDown:` takes one live event object and returns void.
                let _: () = unsafe { objc2::msg_send![view, keyDown: event] };
            });
        });
    }

    extern "C-unwind" fn panel_key_up(
        panel: &AnyObject,
        _cmd: objc2::runtime::Sel,
        event: &AnyObject,
    ) {
        crate::objc_guard::guarded_void("overlay_panel_key_up", || {
            forward_panel_key(panel, |view| {
                // SAFETY: `keyUp:` takes one live event object and returns void.
                let _: () = unsafe { objc2::msg_send![view, keyUp: event] };
            });
        });
    }

    extern "C-unwind" fn panel_flags_changed(
        panel: &AnyObject,
        _cmd: objc2::runtime::Sel,
        event: &AnyObject,
    ) {
        crate::objc_guard::guarded_void("overlay_panel_flags_changed", || {
            forward_panel_key(panel, |view| {
                // SAFETY: `flagsChanged:` takes one live event object and returns void.
                let _: () = unsafe { objc2::msg_send![view, flagsChanged: event] };
            });
        });
    }

    fn panel_key_subclass(superclass: &'static AnyClass) -> Option<&'static AnyClass> {
        if let Some((class, pinned_superclass)) = PANEL_KEY_CLASS.get() {
            // Never apply a subclass built for another superclass: `set_class` would be UB.
            return std::ptr::eq(*pinned_superclass, superclass).then_some(*class);
        }
        let name = CString::new(format!(
            "GlancePanelKeys{}",
            superclass.name().to_string_lossy()
        ))
        .ok()?;
        let mut builder = ClassBuilder::new(&name, superclass)?;
        // SAFETY: each key method takes one object argument and returns void; the
        // subclass adds no ivars, so the instance layout is unchanged.
        unsafe {
            builder.add_method(
                objc2::sel!(keyDown:),
                panel_key_down as extern "C-unwind" fn(_, _, _) -> _,
            );
            builder.add_method(
                objc2::sel!(keyUp:),
                panel_key_up as extern "C-unwind" fn(_, _, _) -> _,
            );
            builder.add_method(
                objc2::sel!(flagsChanged:),
                panel_flags_changed as extern "C-unwind" fn(_, _, _) -> _,
            );
        }
        let class = builder.register();
        if PANEL_KEY_CLASS.set((class, superclass)).is_err() {
            // Another caller registered the same subclass between the get and the set.
        }
        PANEL_KEY_CLASS.get().map(|(class, _)| *class)
    }

    /// Makes the overlay panel forward key events to its content view (#184, REG-T184-2).
    ///
    /// The content view refuses first responder (see [`pin_overlay_first_mouse`]), so when
    /// Rune keys the panel for a Shelf gesture the panel itself is first responder and
    /// AppKit delivers `keyDown:`/`keyUp:`/`flagsChanged:` here. Forwarding to the content
    /// view reproduces the delivery winit had as first responder — with IME disallowed it
    /// queued the same keyboard events without `interpretKeyEvents:` — without ever
    /// activating a text input context for the `NSTextInputClient` view. The runtime
    /// subclass is scoped to the overlay panel instance (Settings keeps native key
    /// routing) and adds no ivars. Returns whether the pin holds.
    pub fn pin_overlay_key_forwarding(window_number: Option<u32>) -> bool {
        if !glance_core::autofill::overlay_panel_forwards_keys_to_content_view() {
            return false;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(panel) = resolve_window(mtm, window_number) else {
            return false;
        };
        let current = panel.class();
        if let Some((class, superclass)) = PANEL_KEY_CLASS.get() {
            if std::ptr::eq(*class, current) {
                return true;
            }
            if !std::ptr::eq(*superclass, current) {
                return false;
            }
        }
        let Some(class) = panel_key_subclass(current) else {
            return false;
        };
        // SAFETY: `class` is a runtime subclass of the panel's current class with no extra
        // ivars and compatible key-method overrides; see `AnyObject::set_class`.
        unsafe {
            AnyObject::set_class(&panel, class);
        }
        true
    }

    /// Whether the overlay panel carries the key-forwarding pin.
    pub fn overlay_key_forwarding_pinned(window_number: Option<u32>) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(panel) = resolve_window(mtm, window_number) else {
            return false;
        };
        PANEL_KEY_CLASS
            .get()
            .is_some_and(|(class, _)| std::ptr::eq(*class, panel.class()))
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    OverlayKeyModifiers, OverlayMouseKind, OverlayWindowStatus, capture_window_png,
    deactivate_glance, enable_settings_window_movement, enable_window_movement,
    main_screen_visible_origin, move_window_by, overlay_first_mouse_pinned,
    overlay_key_forwarding_pinned, overlay_window_status, pin_overlay_first_mouse,
    pin_overlay_key_forwarding, resync_overlay_pointer_if_inside, schedule_overlay_mouse,
    schedule_resync_overlay_pointer, send_overlay_key, send_overlay_mouse, window_frame,
    window_movement_flags,
};

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayWindowStatus {
    pub frame: (f64, f64, f64, f64),
    pub visible: bool,
    pub alpha: f64,
    pub ignores_mouse: bool,
    pub is_key: bool,
}

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayMouseKind {
    Moved,
    Entered,
    Exited,
    Down,
    Up,
    Dragged,
}

#[cfg(not(target_os = "macos"))]
pub fn deactivate_glance() {}

#[cfg(not(target_os = "macos"))]
pub fn main_screen_visible_origin() -> Option<(f64, f64)> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn overlay_window_status(_window_number: Option<u32>) -> Option<OverlayWindowStatus> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn send_overlay_mouse(
    _window_number: Option<u32>,
    _kind: OverlayMouseKind,
    _x: f64,
    _y: f64,
    _clicks: isize,
) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayKeyModifiers {
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

#[cfg(not(target_os = "macos"))]
pub fn schedule_overlay_mouse(
    _window_number: Option<u32>,
    _kind: OverlayMouseKind,
    _x: f64,
    _y: f64,
    _clicks: isize,
) {
}

#[cfg(not(target_os = "macos"))]
pub fn resync_overlay_pointer_if_inside(_window_number: Option<u32>) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn schedule_resync_overlay_pointer(
    _window_number: Option<u32>,
    _should_run: impl Fn() -> bool + 'static,
) {
}

#[cfg(not(target_os = "macos"))]
pub fn send_overlay_key(
    _window_number: Option<u32>,
    _key_code: u16,
    _characters: &str,
    _modifiers: OverlayKeyModifiers,
    _down: bool,
) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn enable_settings_window_movement(_window_number: Option<u32>) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn window_movement_flags(_window_number: Option<u32>) -> Option<(bool, bool)> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn window_frame(_window_number: Option<u32>) -> Option<(f64, f64, f64, f64)> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn capture_window_png(_window_number: u32, _path: &str) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn move_window_by(
    _window_number: Option<u32>,
    _dx: f64,
    _dy: f64,
) -> Option<(f64, f64, f64, f64)> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn pin_overlay_first_mouse(_window_number: Option<u32>) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn overlay_first_mouse_pinned(_window_number: Option<u32>) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn pin_overlay_key_forwarding(_window_number: Option<u32>) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn overlay_key_forwarding_pinned(_window_number: Option<u32>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::{centered_origin, window_local_point};

    #[test]
    fn centered_origin_centers_on_primary_and_offset_displays() {
        assert_eq!(
            centered_origin((0.0, 0.0, 1512.0, 982.0), (1.0, 1.0)),
            (755.5, 490.5)
        );
        assert_eq!(
            centered_origin((1512.0, 0.0, 2560.0, 1440.0), (2.0, 2.0)),
            (2791.0, 719.0)
        );
        // A zero-sized host still lands exactly on the display center.
        assert_eq!(
            centered_origin((100.0, 50.0, 200.0, 100.0), (0.0, 0.0)),
            (200.0, 100.0)
        );
    }

    #[test]
    fn window_local_point_maps_inside_and_rejects_outside_bounds() {
        let frame = (560.0, 949.0, 680.0, 220.0);
        // Cursor over the expanded Now tab in AppKit screen coordinates.
        assert_eq!(
            window_local_point((629.0, 1143.0), frame),
            Some((69.0, 194.0))
        );
        // Inclusive bottom-left corner, half-open top-right boundary.
        assert_eq!(window_local_point((560.0, 949.0), frame), Some((0.0, 0.0)));
        assert_eq!(window_local_point((1240.0, 1143.0), frame), None);
        assert_eq!(window_local_point((629.0, 1169.0), frame), None);
        assert_eq!(window_local_point((559.0, 1143.0), frame), None);
        assert_eq!(window_local_point((629.0, 948.0), frame), None);
        assert_eq!(
            window_local_point((629.0, 1143.0), (560.0, 949.0, 0.0, 220.0)),
            None
        );
    }
}
