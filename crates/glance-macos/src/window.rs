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

    /// `-[NSView inputContext]` override suppressing the text input context (#184,
    /// REG-T184-2). The overlay content view is winit's `NSTextInputClient`; returning
    /// `nil` here means AppKit never creates an `NSTextInputContext` for it, so
    /// TextInputUI never spawns `AutoFill (Glance)` (see `glance_core::autofill`). The
    /// view keeps native `acceptsFirstResponder` and winit's own key delivery; no
    /// panel-level key forwarding is needed.
    extern "C-unwind" fn suppressed_input_context(
        _view: &AnyObject,
        _cmd: objc2::runtime::Sel,
    ) -> *mut AnyObject {
        std::ptr::null_mut()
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
            if !glance_core::autofill::overlay_view_provides_input_context() {
                builder.add_method(
                    objc2::sel!(inputContext),
                    suppressed_input_context as extern "C-unwind" fn(_, _) -> _,
                );
            }
        }
        let class = builder.register();
        if FIRST_MOUSE_CLASS.set((class, superclass)).is_err() {
            // Another caller registered the same subclass between the get and the set.
        }
        FIRST_MOUSE_CLASS.get().map(|(class, _)| *class)
    }

    /// Whether `view`'s real runtime `isa` may safely be replaced by
    /// `AnyObject::set_class` (#184, REG-T184-3). AppKit/Foundation internally
    /// KVO-swizzle observed objects to a `NSKVONotifying_*` subclass (hiding it
    /// behind `-class`); replacing that isa breaks the object's `dealloc`
    /// (rc2: `-[NSWindow dealloc]` could not remove its `_windowLayerContext`
    /// observer after a panel-level swizzle clobbered the KVO subclass).
    /// Reads the real isa with `objc2::ffi::object_getClass` and requires it
    /// non-null, identical to the class the caller resolved for the view, and
    /// not a `NSKVONotifying_*` class. Any doubt is a clean `false`.
    pub(crate) fn isa_safe_for_set_class(view: &AnyObject, current: &AnyClass) -> bool {
        // SAFETY: `view` is a live object; `object_getClass` only reads its isa
        // pointer. A null result means the object has no usable class.
        let real_isa = unsafe { objc2::ffi::object_getClass(std::ptr::from_ref(view)) };
        if real_isa.is_null() {
            return false;
        }
        if !std::ptr::eq(real_isa, current) {
            return false;
        }
        // SAFETY: `real_isa` is non-null and points at a registered class, as
        // every live object's isa does. `name()` only reads the class name.
        let name = unsafe { &*real_isa }.name();
        !name.to_bytes().starts_with(b"NSKVONotifying_")
    }

    /// Pins the first-mouse/input-context subclass onto one live view instance.
    ///
    /// The KVO-safety guard runs before any class replacement: a view whose
    /// real isa is already a `NSKVONotifying_*` subclass is left untouched and
    /// this returns `false`.
    pub(crate) fn pin_first_mouse_on_view(view: &AnyObject) -> bool {
        let current = view.class();
        if !isa_safe_for_set_class(view, current) {
            return false;
        }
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
        if !isa_safe_for_set_class(view, current) {
            return false;
        }
        // SAFETY: `class` is a runtime subclass of the view's current class with no extra
        // ivars and compatible `acceptsFirstMouse:`/`inputContext` overrides, and the
        // KVO-safety check above proved the view's real isa is not a live KVO subclass.
        unsafe {
            AnyObject::set_class(view, class);
        }
        true
    }

    /// Pins `acceptsFirstMouse` to true on the overlay's content view.
    ///
    /// Rune's winit view already defaults to true, but the first media click while Glance is
    /// inactive is an acceptance criterion, so Glance pins it explicitly instead of relying on
    /// a dependency default. The same subclass instance also suppresses the input
    /// context (#184, REG-T184-2): its `inputContext` returns `nil`, so keying the
    /// panel never activates an `NSTextInputContext` and never spawns the
    /// `AutoFill (Glance)` helper, while the view keeps native first-responder
    /// keyboard delivery. The runtime subclass is scoped to the overlay view
    /// instance only (Settings keeps native behaviour), adds no ivars, and is
    /// applied only when the KVO-safety guard proves the view's isa is not
    /// already a live `NSKVONotifying_*` subclass. The panel window's isa is
    /// never touched (REG-T184-3). Returns whether the pin holds.
    pub fn pin_overlay_first_mouse(window_number: Option<u32>) -> bool {
        let Some(view) = overlay_content_view(window_number) else {
            return false;
        };
        pin_first_mouse_on_view(&view)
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

    /// Whether the pinned overlay view's `inputContext` is suppressed (`nil`).
    ///
    /// Requires the first-mouse/input-context pin to hold, then sends
    /// `inputContext` to the live content view and checks for null. A missing
    /// window or an unpinned view is `false`, never a guess.
    pub fn overlay_input_context_suppressed(window_number: Option<u32>) -> bool {
        let Some(view) = overlay_content_view(window_number) else {
            return false;
        };
        let pinned = FIRST_MOUSE_CLASS
            .get()
            .is_some_and(|(class, _)| std::ptr::eq(*class, view.class()));
        if !pinned {
            return false;
        }
        // SAFETY: `inputContext` takes no arguments and returns an object
        // pointer (null when suppressed) on the main thread.
        let context: *mut AnyObject = unsafe { objc2::msg_send![&*view, inputContext] };
        context.is_null()
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    OverlayKeyModifiers, OverlayMouseKind, OverlayWindowStatus, capture_window_png,
    deactivate_glance, enable_settings_window_movement, enable_window_movement,
    main_screen_visible_origin, move_window_by, overlay_first_mouse_pinned,
    overlay_input_context_suppressed, overlay_window_status, pin_overlay_first_mouse,
    resync_overlay_pointer_if_inside, schedule_overlay_mouse, schedule_resync_overlay_pointer,
    send_overlay_key, send_overlay_mouse, window_frame, window_movement_flags,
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
pub fn overlay_input_context_suppressed(_window_number: Option<u32>) -> bool {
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

/// Native AppKit proofs for the overlay pin (#184, REG-T184-2/REG-T184-3).
///
/// `cargo test` runs `#[test]`s on libtest worker threads, never the main
/// thread, so `MainThreadMarker::new()` is `None` here; the marker is
/// created unchecked and used only to allocate objects that are never
/// ordered front, never made key, and never driven by a runloop. The
/// window-number entry points gate on the real main-thread marker (and are
/// exercised in the app), so these proofs use the view-level pin seam the
/// public entry point delegates to, plus direct selector sends.
#[cfg(all(test, target_os = "macos"))]
mod macos_pin_tests {
    use objc2::ffi::object_getClass;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyObject, NSObjectProtocol};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSPanel, NSView, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    use super::imp::{isa_safe_for_set_class, pin_first_mouse_on_view};

    define_class!(
        /// Stand-in for winit's overlay content view: a real `NSView` whose
        /// `acceptsFirstResponder` is `YES`, like production's `WinitView`.
        /// A plain `NSView` refuses first responder by default, so it cannot
        /// prove the pin preserves native first-responder delivery.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceTestWinitView"]
        struct TestWinitView;

        unsafe impl NSObjectProtocol for TestWinitView {}

        impl TestWinitView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool {
                crate::objc_guard::guarded("window_test_accepts_first_responder", true, || true)
            }
        }
    );

    // REG-T184-2: see docs/regressions.md
    // REG-T184-3: see docs/regressions.md
    #[test]
    fn pinned_panel_view_keeps_first_responder_and_suppresses_input_context() {
        // SAFETY: libtest worker thread (see module doc); the marker only
        // allocates objects that stay off-screen and unkeyed.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        autoreleasepool(|_| {
            let _app = NSApplication::sharedApplication(mtm);
            let panel: Retained<NSPanel> = NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                NSRect::new(NSPoint::new(-10000.0, -10000.0), NSSize::new(200.0, 100.0)),
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: `initWithFrame:` on the freshly allocated stand-in view
            // returns a retained, fully initialized instance.
            let view: Retained<TestWinitView> =
                unsafe { msg_send![mtm.alloc(), initWithFrame: NSRect::ZERO] };
            panel.setContentView(Some(&view));
            // The stand-in mimics winit before the pin: first responder yes.
            assert!(
                view.acceptsFirstResponder(),
                "stand-in must mimic WinitView acceptsFirstResponder=YES before pin"
            );
            let view_any: &AnyObject = &view;
            assert!(
                pin_first_mouse_on_view(view_any),
                "pin must hold on a fresh stand-in view set into a real NSPanel"
            );
            assert!(
                view.acceptsFirstMouse(None),
                "pinned view must accept the first mouse"
            );
            assert!(
                view.acceptsFirstResponder(),
                "pin must keep native acceptsFirstResponder=YES for Shelf keys"
            );
            // SAFETY: `inputContext` takes no arguments and returns an object
            // pointer; the pinned override returns null.
            let context: *mut AnyObject = unsafe { msg_send![&view, inputContext] };
            assert!(
                context.is_null(),
                "pinned view inputContext must be nil so no text input context activates"
            );
            panel.close();
            drop(panel);
            drop(view);
        });
        // Reaching here without aborting is the dealloc proof: closing and
        // releasing the panel (dealloc at close, drop, or pool drain) raised
        // no KVO/observer exception.
    }

    // REG-T184-3: see docs/regressions.md
    #[test]
    fn kvo_swizzled_view_is_detected_and_never_pinned() {
        // SAFETY: libtest worker thread (see module doc); the marker only
        // allocates Foundation/AppKit objects that are never displayed.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let _app = NSApplication::sharedApplication(mtm);
        let view = NSView::new(mtm);
        let observer = NSView::new(mtm);
        let view_any: &AnyObject = &view;
        let key_path = NSString::from_str("hidden");
        // SAFETY: `addObserver:forKeyPath:options:context:` with a live
        // observer, a valid key path string, no options, and a null context;
        // AppKit registers the observer and KVO-swizzles the view's isa.
        unsafe {
            let _: () = msg_send![&*view, addObserver: &*observer, forKeyPath: &*key_path, options: 0usize, context: std::ptr::null_mut::<std::ffi::c_void>()];
        }
        // SAFETY: `view_any` is a live object; only its isa pointer is read.
        let real_isa = unsafe { object_getClass(std::ptr::from_ref(view_any)) };
        assert!(!real_isa.is_null(), "live view must have a real isa");
        // SAFETY: `real_isa` is non-null and points at a registered class.
        let real_name = unsafe { &*real_isa }.name().to_bytes().to_owned();
        assert!(
            real_name.starts_with(b"NSKVONotifying_"),
            "KVO registration must swizzle the isa, got {:?}",
            String::from_utf8_lossy(&real_name)
        );
        assert!(
            !isa_safe_for_set_class(view_any, view_any.class()),
            "KVO-safety guard must detect the NSKVONotifying isa"
        );
        assert!(
            !pin_first_mouse_on_view(view_any),
            "pin must refuse a KVO-swizzled view without touching its isa"
        );
        // SAFETY: `view_any` is still live; only its isa pointer is read.
        let isa_after = unsafe { object_getClass(std::ptr::from_ref(view_any)) };
        assert!(
            std::ptr::eq(real_isa, isa_after),
            "a refused pin must leave the KVO isa untouched"
        );
        // SAFETY: removing exactly the observer registered above, with the
        // same key path and context, precedes releasing the view.
        unsafe {
            let _: () = msg_send![&*view, removeObserver: &*observer, forKeyPath: &*key_path, context: std::ptr::null_mut::<std::ffi::c_void>()];
        }
        drop(observer);
        drop(view);
    }
}
