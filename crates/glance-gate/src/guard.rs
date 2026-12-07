//! The safety guard seam: Discord, microphone, camera, screen lock, real input and the hidden
//! watcher. The runner samples it before a stage and while a stage runs.

use std::fmt;

/// Whether a device is in use. `Unknown` is conservative: it blocks a visible stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceUse {
    Idle,
    InUse,
    Unknown,
}

impl DeviceUse {
    pub fn blocks_visible(self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub fn is_in_use(self) -> bool {
        matches!(self, Self::InUse)
    }
}

/// The hidden watcher required on the Mac. On Linux there is nothing to watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatcherHealth {
    Healthy,
    Missing,
    Violation,
    NotRequired,
}

/// One guard sample.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardSnapshot {
    /// Pid of any Discord process, including a helper.
    pub discord_process: Option<u32>,
    pub microphone: DeviceUse,
    pub camera: DeviceUse,
    pub screen_locked: bool,
    /// A real HID event arrived since the previous sample.
    pub real_input_since_last: bool,
    pub hidden_watcher: WatcherHealth,
}

impl GuardSnapshot {
    /// A call is active when Discord is running or the microphone or camera is not idle. An
    /// unknown device state counts as active: a hidden stage then gets the background lane,
    /// which is the safe choice. A visible stage is blocked by `blocks_visible` instead.
    pub fn call_active(&self) -> bool {
        self.discord_process.is_some()
            || !matches!(self.microphone, DeviceUse::Idle)
            || !matches!(self.camera, DeviceUse::Idle)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardError {
    pub message: String,
}

impl GuardError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for GuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for GuardError {}

/// The safety seam.
pub trait Guard {
    fn sample(&mut self) -> Result<GuardSnapshot, GuardError>;
}
