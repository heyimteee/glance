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
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSWindow};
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

    /// Enables native movement for the window with `window_number` (or the key window when the
    /// native number is not known yet). Returns whether a window was found.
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
}

#[cfg(target_os = "macos")]
pub use imp::{
    enable_settings_window_movement, enable_window_movement, move_window_by, window_frame,
    window_movement_flags,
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
