//! Background/gate mode: drive Glance's programmatic stages without taking the user's
//! keyboard, activation, or cursor.
//!
//! The release gate and live harnesses need to open Settings, reveal the notch and exercise
//! the Shelf while the user keeps working in another app. Background mode is the single pure
//! decision behind that: Settings opens show-only, and every explicit key request is dropped
//! before it reaches the native overlay. The macOS focus/cursor evidence is recorded
//! separately; this module owns only the policy.

use crate::platform::PlatformCommand;
use crate::settings::SettingsOpenMode;

/// The focus policy for one process run.
///
/// Enabled by `GLANCE_BACKGROUND` (live harnesses) or by the release-gate env
/// (`GLANCE_RELEASE_GATE` / `GLANCE_GATE_MODE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackgroundMode {
    enabled: bool,
}

impl BackgroundMode {
    /// Builds the policy from the two explicit env signals.
    ///
    /// Either signal is sufficient: a live test can request background mode without being the
    /// release gate, and the gate always runs in background mode even if a caller forgot
    /// `GLANCE_BACKGROUND`.
    pub const fn from_signals(background_env: bool, gate_env: bool) -> Self {
        Self {
            enabled: background_env || gate_env,
        }
    }

    /// Builds the policy from one already-combined signal.
    pub const fn from_requested(requested: bool) -> Self {
        Self { enabled: requested }
    }

    /// Whether the process is running in background/gate mode.
    pub const fn is_enabled(self) -> bool {
        self.enabled
    }

    /// Background Settings opens with `show()` only; foreground opens keep native focus.
    pub const fn settings_open_mode(self) -> SettingsOpenMode {
        SettingsOpenMode::from_background(self.enabled)
    }

    /// Whether an explicit key request may reach the native overlay.
    ///
    /// The notch already uses Rune's `KeyPolicy::Explicit`, so hover/media/reveals never ask
    /// for keys. This gate covers the remaining explicit Shelf gesture: while background mode
    /// is on, even `RequestOverlayKeys` is dropped, so no programmatic stage can take the keys.
    /// The hover-scoped `Cmd+V` registration is dropped for the same reason: automated runs
    /// must never grab the user's paste chord.
    pub const fn key_requests_allowed(self) -> bool {
        !self.enabled
    }

    /// Whether a command produced by the pure state machine may reach the platform sink.
    pub fn forwards_command(self, command: &PlatformCommand) -> bool {
        if self.key_requests_allowed() {
            return true;
        }
        !matches!(
            command,
            PlatformCommand::RequestOverlayKeys
                | PlatformCommand::SetShelfPasteShortcut { enabled: true }
        )
    }
}

/// Counters from the release gate's synthetic hover-expand stage (#60).
///
/// `suppressed` counts the scoped `Cmd+V` registrations dropped by [`BackgroundMode`],
/// `forwarded` counts any that reached the platform, and `registered` is the native
/// registration mirror after the pointer left. The stage is the gate's proof that the hover
/// register path ran at all; without it `suppressed` stays zero and the gate must fail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoverPasteStageEvidence {
    pub suppressed: u64,
    pub forwarded: u64,
    pub registered: bool,
}

impl HoverPasteStageEvidence {
    /// Whether the stage exercised the hover registration and left no native grab behind.
    pub const fn passed(self) -> bool {
        self.suppressed >= 1 && self.forwarded == 0 && !self.registered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::OverlayInputMode;

    #[test]
    fn either_env_signal_enables_background_mode() {
        assert!(BackgroundMode::from_signals(true, false).is_enabled());
        assert!(BackgroundMode::from_signals(false, true).is_enabled());
        assert!(BackgroundMode::from_signals(true, true).is_enabled());
        assert!(!BackgroundMode::from_signals(false, false).is_enabled());
    }

    #[test]
    fn only_explicit_key_requests_are_suppressed() {
        let background = BackgroundMode::from_signals(false, true);
        assert!(!background.forwards_command(&PlatformCommand::RequestOverlayKeys));
        assert!(
            !background.forwards_command(&PlatformCommand::SetShelfPasteShortcut { enabled: true })
        );
        assert!(background.forwards_command(&PlatformCommand::ReleaseOverlayKeys));
        assert!(
            background.forwards_command(&PlatformCommand::SetShelfPasteShortcut { enabled: false })
        );
        assert!(
            background
                .forwards_command(&PlatformCommand::SetOverlayInput(OverlayInputMode::Regions))
        );
        // The GPU lifetime policy is not a key policy: a background gate/live harness must
        // still observe the same idle release the user gets.
        assert!(background.forwards_command(&PlatformCommand::ReleaseGpuSurface));
        assert!(background.forwards_command(&PlatformCommand::ParkGpuSurface));
    }

    #[test]
    fn a_background_hover_stage_must_prove_suppression_without_a_native_registration() {
        // The release gate's hover-expand stage is the only proof that the pointer-driven
        // Cmd+V registration path actually ran. It passes only when one registration was
        // emitted and dropped by background mode, nothing was forwarded, and no native grab
        // survived.
        let evidence = |suppressed: u64, forwarded: u64, registered: bool| {
            HoverPasteStageEvidence {
                suppressed,
                forwarded,
                registered,
            }
            .passed()
        };

        assert!(evidence(1, 0, false));
        assert!(evidence(2, 0, false));
        assert!(
            !evidence(0, 0, false),
            "a gate run that never emitted a hover registration proves nothing"
        );
        assert!(
            !evidence(1, 1, false),
            "a forwarded registration would grab the user's paste chord"
        );
        assert!(
            !evidence(1, 0, true),
            "a native registration must not survive the hover stage"
        );
    }
}
