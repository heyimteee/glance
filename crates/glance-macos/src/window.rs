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

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::CString;
    use std::sync::OnceLock;

    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder};
    use objc2_app_kit::{NSApplication, NSView, NSWindow};
    use objc2_foundation::{NSPoint, NSRect};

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

    fn frame_rect(window: &NSWindow) -> (f64, f64, f64, f64) {
        let NSRect { origin, size } = window.frame();
        (origin.x, origin.y, size.width, size.height)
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
    /// a dependency default. The runtime subclass is scoped to the overlay view (Settings keeps
    /// native first-click behavior) and adds no ivars. Returns whether the pin holds.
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
}

#[cfg(target_os = "macos")]
pub use imp::{
    enable_settings_window_movement, enable_window_movement, move_window_by,
    overlay_first_mouse_pinned, pin_overlay_first_mouse, window_frame, window_movement_flags,
};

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

#[cfg(test)]
mod tests {
    use super::centered_origin;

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
}
