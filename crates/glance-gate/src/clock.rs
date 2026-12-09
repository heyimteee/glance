//! Time is injected so the runner's stop, timeout and journal behaviour is tested in virtual
//! time on Linux.

use std::time::Instant;

/// A monotonic millisecond clock and sleeper.
pub trait Clock {
    /// Milliseconds since the run started.
    fn now_ms(&mut self) -> u64;
    /// Sleep for at most `ms`. A real clock may sleep a little longer.
    fn sleep_ms(&mut self, ms: u64);

    /// Wall-clock milliseconds since the Unix epoch, for a stored pass's proof time. Virtual
    /// clocks keep the default; only a test that asserts a proof time needs to override it.
    fn unix_ms(&mut self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
            .unwrap_or(0)
    }
}

/// The production clock.
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&mut self) -> u64 {
        self.start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }

    fn sleep_ms(&mut self, ms: u64) {
        if ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
    }
}
