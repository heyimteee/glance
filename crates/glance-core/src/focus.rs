//! Pure focus-session rules for Glance's native Settings window.
//!
//! Settings is a normal activating `NSWindow`: opening it makes Glance active, and closing it
//! should hand activation back to the app the user came from. This module owns only the
//! decision of *whether* that handoff may happen; the `glance-macos` adapter performs the
//! AppKit activation. Keeping it pure makes every rule (capture before activation, invalidate
//! on a user switch, restore at most once) testable without a window server.
//!
//! The contract:
//! - [`SettingsFocusSession::begin`] captures the frontmost app *before* Settings activates.
//! - [`SettingsFocusSession::user_switched`] invalidates the capture when the user switches to
//!   another app while Settings is open, so closing never steals focus back.
//! - [`SettingsFocusSession::closed`] returns the captured app once, for a cooperative restore.

/// An app that was frontmost before Glance activated Settings.
///
/// `bundle_id` is a second identity check: if the pid was recycled after the previous app quit,
/// the adapter must not activate an unrelated process.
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

/// Whether a Settings focus session currently holds a restore target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsFocusPhase {
    /// Settings is not open, or it opened without activating (background mode).
    #[default]
    Idle,
    /// The frontmost app was captured and may be restored when Settings closes.
    Held,
    /// The user switched away while Settings was open; the capture is stale.
    Invalidated,
}

/// The focus-session state machine for one Settings window.
#[derive(Clone, Debug, Default)]
pub struct SettingsFocusSession {
    previous: Option<FrontmostApp>,
    invalidated: bool,
}

impl SettingsFocusSession {
    pub const fn new() -> Self {
        Self {
            previous: None,
            invalidated: false,
        }
    }

    pub const fn phase(&self) -> SettingsFocusPhase {
        if self.previous.is_some() {
            SettingsFocusPhase::Held
        } else if self.invalidated {
            SettingsFocusPhase::Invalidated
        } else {
            SettingsFocusPhase::Idle
        }
    }

    /// Captures `frontmost` as the app to restore when Settings closes.
    ///
    /// `None` means the frontmost app is Glance itself (or unknown, or a background open): it
    /// leaves an existing capture untouched and starts no session on its own. Beginning again
    /// from a different app replaces the target, so a Settings re-focus from the tray restores
    /// the app the user was actually in.
    pub fn begin(&mut self, frontmost: Option<FrontmostApp>) -> bool {
        let Some(frontmost) = frontmost else {
            return false;
        };
        self.previous = Some(frontmost);
        self.invalidated = false;
        true
    }

    /// The user switched to another app while Settings was open: never steal it back.
    pub fn user_switched(&mut self) -> bool {
        if self.phase() != SettingsFocusPhase::Held {
            return false;
        }
        self.previous = None;
        self.invalidated = true;
        true
    }

    /// Settings closed. Returns the app to restore, at most once.
    pub fn closed(&mut self) -> Option<FrontmostApp> {
        let previous = self.previous.take();
        self.invalidated = false;
        previous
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
