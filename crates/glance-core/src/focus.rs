//! Pure focus evidence for the release gate, plus the focus-ring helper.
//!
//! Settings ships as a non-activating panel with no focus restore: opening it never takes app
//! activation, and closing it never activates another app. This module therefore keeps only the
//! snapshots the gate compares before/after every stage and the focus-ring geometry. There is
//! deliberately no restore-session state.

/// An app observed as frontmost for focus evidence.
///
/// `bundle_id` is a second identity check: the pid/bundle pair keeps gate output and before/after
/// comparisons from mistaking a recycled pid for the app the stage started with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontmostApp {
    pid: i32,
    bundle_id: Option<String>,
}

impl FrontmostApp {
    pub fn new(pid: i32, bundle_id: Option<String>) -> Self {
        Self { pid, bundle_id }
    }

    pub const fn pid(&self) -> i32 {
        self.pid
    }

    pub fn bundle_id(&self) -> Option<&str> {
        self.bundle_id.as_deref()
    }
}

/// A screen/cursor point captured for focus evidence.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CursorPosition {
    pub x: f64,
    pub y: f64,
}

impl CursorPosition {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// The frontmost app, Glance's key window, cursor, and activation state at one instant.
///
/// The release gate captures this before and after every programmatic stage and fails on any
/// change. Cursor equality is intentionally exact: a gate that leaves the user's pointer
/// "almost" where it found it has still interrupted them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FocusSnapshot {
    pub frontmost_app: Option<FrontmostApp>,
    pub key_window: Option<u32>,
    pub cursor: CursorPosition,
    pub glance_active: bool,
}

impl FocusSnapshot {
    pub const fn new(
        frontmost_app: Option<FrontmostApp>,
        key_window: Option<u32>,
        cursor: CursorPosition,
        glance_active: bool,
    ) -> Self {
        Self {
            frontmost_app,
            key_window,
            cursor,
            glance_active,
        }
    }

    /// What changed between `before` and this snapshot.
    pub fn changed_from(&self, before: &Self) -> FocusChange {
        FocusChange {
            frontmost_app: self.frontmost_app != before.frontmost_app,
            key_window: self.key_window != before.key_window,
            cursor: self.cursor != before.cursor,
            active: self.glance_active != before.glance_active,
        }
    }

    /// Stable `pid:bundle` label for `GATE_FOCUS` output.
    pub fn frontmost_label(&self) -> String {
        self.frontmost_app.as_ref().map_or_else(
            || String::from("unknown"),
            |app| match app.bundle_id() {
                Some(bundle) => format!("{}:{bundle}", app.pid()),
                None => app.pid().to_string(),
            },
        )
    }

    /// Stable cursor label for `GATE_CURSOR` output.
    pub fn cursor_label(&self) -> String {
        format!("({:.1},{:.1})", self.cursor.x, self.cursor.y)
    }
}

/// Records whether the test process was ever active during a harness run.
///
/// The before/after [`FocusSnapshot`] guard sees only the endpoints, so a run that activates the
/// test process and deactivates it again looks clean (#149). The harness feeds every activation
/// notification (and periodic sample) into one trace; any active sample fails the run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActivationTrace {
    active_samples: u64,
}

impl ActivationTrace {
    pub const fn new() -> Self {
        Self { active_samples: 0 }
    }

    /// Records one observation. An active observation is sticky: ending inactive does not clear
    /// the evidence.
    pub const fn observe(&mut self, app_active: bool) {
        if app_active {
            self.active_samples += 1;
        }
    }

    pub const fn active_samples(&self) -> u64 {
        self.active_samples
    }

    pub const fn ever_active(&self) -> bool {
        self.active_samples > 0
    }
}

/// Which parts of the focus evidence moved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusChange {
    pub frontmost_app: bool,
    pub key_window: bool,
    pub cursor: bool,
    pub active: bool,
}

impl FocusChange {
    /// True when the gate may keep the stage as background-safe.
    pub const fn unchanged(&self) -> bool {
        !(self.frontmost_app || self.key_window || self.cursor || self.active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmost_app_keeps_pid_and_bundle_for_identity_checks() {
        let app = FrontmostApp::new(410, Some("com.apple.Safari".into()));
        assert_eq!(app.pid(), 410);
        assert_eq!(app.bundle_id(), Some("com.apple.Safari"));
        assert_eq!(FrontmostApp::new(7, None).bundle_id(), None);
    }
}

/// Focus ring inside a view's own bounds.
///
/// AppKit clips `drawRect:` to the dirty rect, and the QA path invalidates only `bounds`.
/// Drawing a ring at a negative origin therefore loses it; the ring must be inset so it is
/// painted both on screen and by the own-window capture. `inset` is clamped so tiny controls
/// still get a positive ring.
pub fn inset_focus_ring(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    inset: f64,
) -> (f64, f64, f64, f64) {
    let inset = inset.min(width / 3.0).min(height / 3.0).max(0.0);
    (
        x + inset,
        y + inset,
        (width - 2.0 * inset).max(0.0),
        (height - 2.0 * inset).max(0.0),
    )
}

#[cfg(test)]
mod focus_ring_tests {
    use super::inset_focus_ring;

    #[test]
    fn focus_ring_stays_inside_the_view_bounds() {
        for (w, h) in [(38.0, 22.0), (120.0, 30.0), (8.0, 8.0)] {
            let (x, y, rw, rh) = inset_focus_ring(10.0, 20.0, w, h, 2.0);
            assert!(x >= 10.0 && y >= 20.0);
            assert!(x + rw <= 10.0 + w + 1e-9);
            assert!(y + rh <= 20.0 + h + 1e-9);
            assert!(rw > 0.0 && rh > 0.0);
        }
    }
}
