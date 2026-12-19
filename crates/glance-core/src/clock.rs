//! Injected monotonic time and clocks for the pure core state machines.
//!
//! The core owns its deadlines as absolute [`CoreTime`] instants measured from an injected
//! clock. Production uses [`SystemClock`], anchored once per process to a monotonic
//! [`Instant`]; deterministic tests inject [`ManualClock`] or pass explicit `CoreTime` values
//! to `NotchMachine::step` and `NotchMachine::poll_deadlines`.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Monotonic time as seen by the core, measured from an arbitrary process-local anchor.
///
/// The wrapper keeps deadline arithmetic in one type and makes time an explicit input to
/// every transition instead of reading the host clock inside the state machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CoreTime(pub Duration);

impl CoreTime {
    /// The clock anchor / zero instant.
    pub const ZERO: Self = Self(Duration::ZERO);

    /// Wraps a [`Duration`] since the clock anchor.
    pub const fn new(duration: Duration) -> Self {
        Self(duration)
    }

    /// Elapsed duration since the clock anchor.
    pub const fn as_duration(self) -> Duration {
        self.0
    }

    /// Constructs a time from whole milliseconds.
    pub const fn from_millis(millis: u64) -> Self {
        Self(Duration::from_millis(millis))
    }

    /// Constructs a time from fractional seconds.
    ///
    /// Non-finite and negative values clamp to the clock anchor; NaN never panics a caller
    /// that got a bad host timestamp.
    pub fn from_secs_f64(secs: f64) -> Self {
        if secs.is_finite() && secs > 0.0 {
            Self(Duration::from_secs_f64(secs))
        } else {
            Self::ZERO
        }
    }

    /// Returns the time as fractional seconds since the clock anchor.
    pub fn as_secs_f64(self) -> f64 {
        self.0.as_secs_f64()
    }

    /// Adds a duration, saturating at the maximum representable time instead of overflowing.
    pub const fn saturating_add(self, duration: Duration) -> Self {
        Self(self.0.saturating_add(duration))
    }

    /// Subtracts a duration, returning `None` when the result would be before the anchor.
    pub const fn checked_sub(self, duration: Duration) -> Option<Self> {
        match self.0.checked_sub(duration) {
            Some(remaining) => Some(Self(remaining)),
            None => None,
        }
    }
}

/// Source of [`CoreTime`] for hosts that inject time into the core.
pub trait Clock: Send + Sync {
    /// The current monotonic time.
    fn now(&self) -> CoreTime;
}

/// Process-local monotonic clock anchored once to an [`Instant`].
#[derive(Clone, Copy, Debug)]
pub struct SystemClock {
    anchor: &'static OnceLock<Instant>,
}

impl SystemClock {
    /// Creates a clock anchored to the process-wide monotonic origin.
    pub const fn new() -> Self {
        Self {
            anchor: &SYSTEM_CLOCK_ANCHOR,
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> CoreTime {
        let origin = self.anchor.get_or_init(Instant::now);
        CoreTime(origin.elapsed())
    }
}

static SYSTEM_CLOCK_ANCHOR: OnceLock<Instant> = OnceLock::new();

/// Deterministic injectable clock for tests and harnesses.
///
/// Clones share the same timeline, and `advance`/`set` take `&self`, so a host and its test
/// can hold handles to one manual timeline.
#[derive(Clone, Debug)]
pub struct ManualClock {
    now: Arc<Mutex<CoreTime>>,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualClock {
    /// Creates a manual clock at the anchor (`CoreTime::ZERO`).
    pub fn new() -> Self {
        Self {
            now: Arc::new(Mutex::new(CoreTime::ZERO)),
        }
    }

    /// Creates a manual clock starting at `start`.
    pub fn starting_at(start: CoreTime) -> Self {
        Self {
            now: Arc::new(Mutex::new(start)),
        }
    }

    /// Advances time by `by` and returns the new instant.
    pub fn advance(&self, by: Duration) -> CoreTime {
        let mut guard = self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = guard.saturating_add(by);
        *guard
    }

    /// Sets the clock to an absolute instant.
    pub fn set(&self, now: CoreTime) {
        *self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> CoreTime {
        *self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
