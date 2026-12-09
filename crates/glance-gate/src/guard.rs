//! The safety guard seam: Discord, microphone, camera, screen lock, real input and the hidden
//! watcher. The runner samples it before a stage and on a one-second deadline while it runs.

use std::fmt;
use std::path::Path;

/// What a guard sample needs to cover. Hidden stages get a cheap watch sample each second and a
/// full start/end sample for call state and HID input; visible stages get the full sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardSample {
    /// The one full sample before an away run starts. It refuses a playing video, a locked
    /// screen, Discord and the devices. A healthy hidden watcher is expected here; the runner
    /// stops it after quitting Glance.
    AwayStart,
    /// The one full sample before a non-away visible stage starts. A healthy hidden watcher is
    /// refused: that run has no stop step.
    VisibleStart,
    /// The twice-a-second sample while a visible run is in flight: Discord, microphone, camera
    /// and real input only, exactly the commands the morning script runs in its own loop.
    Visible,
    HiddenStart,
    HiddenWatch,
    HiddenEnd,
}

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
    /// Another process holds a display-sleep assertion (a playing video). Only the pre-start
    /// sample checks this; caffeinate's own assertion is ignored.
    pub video_playing: bool,
    /// A real HID event arrived since the previous visible sample.
    pub real_input_since_last: bool,
    pub hidden_watcher: WatcherHealth,
    /// `HIDIdleTime` at a hidden start/end sample. The runner compares start and end.
    pub hid_idle: Option<u64>,
}

impl GuardSnapshot {
    /// A call is active when Discord is running or a device is not idle. Unknown counts as
    /// active: a hidden stage then gets the background lane, which is the safe choice.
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
    fn sample(&mut self, sample: GuardSample) -> Result<GuardSnapshot, GuardError>;

    /// Start the one listen-only user-input detector for a hidden run. Adapters without a
    /// detector do nothing; the caller then keeps today's strict attribution.
    fn start_user_input(&mut self, _watch: &Path) -> Result<(), GuardError> {
        Ok(())
    }

    /// The detector file the current run is using, when one is running.
    fn user_input_watch(&self) -> Option<&Path> {
        None
    }

    /// Whether the listen-only user-input detector is still running. A detector that exited (or
    /// never started) cannot vouch for a missing event, so a failure it would have excused counts
    /// as a real failure. Adapters without a detector return false.
    fn user_input_alive(&mut self) -> bool {
        false
    }

    /// Stop the hidden watcher the way the morning script does: create the `STOP` file and wait
    /// for the recorded pid to exit. Adapters without a watcher do nothing.
    fn stop_hidden_watcher(&mut self) -> Result<(), GuardError> {
        Ok(())
    }

    /// Remove `STOP` and start the watcher again if it is not running. Called on every exit path,
    /// including a guard stop, a signal and a panic.
    fn restart_hidden_watcher(&mut self) -> Result<(), GuardError> {
        Ok(())
    }
}
