//! The single monotonic playback clock used for every elapsed/progress read.
//!
//! Glance anchors an observation at the instant it is **received** on the local monotonic
//! clock. The adapter's own `timestamp` is never mixed into app time: a snapshot may be
//! delayed in a queue, and adapter clocks can disagree with the host. The local anchor
//! advances only while playing, resynchronizes on play/pause/seek, and absorbs adapter
//! jitter inside a small drift tolerance so the label never rubber-bands between events.

use std::time::Duration;

use crate::media::PlaybackState;

/// Drift below this is adapter jitter; keep the locally advanced clock instead of jumping.
pub const DEFAULT_CLOCK_DRIFT_TOLERANCE: Duration = Duration::from_millis(350);

/// Slowest/fastest playback rate the local clock will extrapolate (`0.1×..=4×`).
const MIN_PLAYBACK_RATE: f64 = 0.1;
const MAX_PLAYBACK_RATE: f64 = 4.0;

/// One media observation as delivered by a provider.
///
/// `identity` is Glance's stable track identity (not an artwork key). A different identity
/// always re-anchors, even when the reported position happens to be close.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaybackObservation<'a> {
    pub identity: &'a str,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub playback_state: PlaybackState,
    pub rate: f64,
}

/// Monotonic playback position anchored at the local receipt time of the latest snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackClock {
    state: PlaybackState,
    identity: Option<String>,
    anchor_position_secs: f64,
    anchor_at_secs: f64,
    rate: f64,
    duration_secs: f64,
    drift_tolerance_secs: f64,
}

impl Default for PlaybackClock {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackClock {
    pub fn new() -> Self {
        Self {
            state: PlaybackState::Stopped,
            identity: None,
            anchor_position_secs: 0.0,
            anchor_at_secs: 0.0,
            rate: 1.0,
            duration_secs: 0.0,
            drift_tolerance_secs: DEFAULT_CLOCK_DRIFT_TOLERANCE.as_secs_f64(),
        }
    }

    /// Test/advanced seam: a custom drift tolerance (`350 ms` in production).
    pub fn with_drift_tolerance(tolerance: Duration) -> Self {
        let mut clock = Self::new();
        clock.drift_tolerance_secs = tolerance.as_secs_f64();
        clock
    }

    /// Applies an observation captured now (age `0`) and anchors it at `now_secs`.
    pub fn observe(&mut self, observed: PlaybackObservation<'_>, now_secs: f64) {
        self.observe_captured(observed, 0.0, now_secs);
    }

    /// Applies an observation whose capture started `captured_age_secs` ago.
    ///
    /// The position is advanced to the local receipt instant before anchoring, so an
    /// AppleScript/`get` query that took 400 ms does not display a 400 ms-old position.
    pub fn observe_captured(
        &mut self,
        observed: PlaybackObservation<'_>,
        captured_age_secs: f64,
        now_secs: f64,
    ) {
        if !now_secs.is_finite() {
            return;
        }
        if observed.playback_state == PlaybackState::Stopped {
            self.clear();
            return;
        }
        if !observed.position_secs.is_finite() {
            // A metadata-only/malformed timing update must never reset a healthy clock.
            return;
        }

        let rate = effective_rate(observed.playback_state, observed.rate);
        let age = if captured_age_secs.is_finite() {
            captured_age_secs.clamp(0.0, 60.0)
        } else {
            0.0
        };
        let receipt_position = if observed.playback_state == PlaybackState::Playing {
            observed.position_secs + age * rate
        } else {
            observed.position_secs
        };
        let position = clamp_position(receipt_position, observed.duration_secs);
        let identity = observed.identity.trim();

        let same_identity = self
            .identity
            .as_deref()
            .is_some_and(|current| current == identity);
        let same_state = self.state == observed.playback_state;
        let same_rate = (self.rate - rate).abs() < 1e-3;

        let drift = (self.elapsed_at(now_secs) - position).abs();
        let should_anchor = !same_identity
            || !same_state
            || !same_rate
            || !drift.is_finite()
            || drift > self.drift_tolerance_secs;

        self.duration_secs = clamp_duration(observed.duration_secs);
        if should_anchor {
            self.identity = Some(identity.to_string());
            self.state = observed.playback_state;
            self.anchor_position_secs = position;
            self.anchor_at_secs = now_secs;
            self.rate = rate;
        }
    }

    /// Starts or resumes local advance at the current position.
    pub fn play(&mut self, now_secs: f64) {
        if self.state == PlaybackState::Playing || self.identity.is_none() || !now_secs.is_finite()
        {
            return;
        }
        self.anchor_position_secs = self.elapsed_at(now_secs);
        self.anchor_at_secs = now_secs;
        self.state = PlaybackState::Playing;
        if self.rate <= 0.0 {
            self.rate = 1.0;
        }
    }

    /// Freezes the current position.
    pub fn pause(&mut self, now_secs: f64) {
        if self.state != PlaybackState::Playing || !now_secs.is_finite() {
            return;
        }
        self.anchor_position_secs = self.elapsed_at(now_secs);
        self.anchor_at_secs = now_secs;
        self.state = PlaybackState::Paused;
        self.rate = 0.0;
    }

    /// Resynchronizes immediately to a user seek, keeping the current play/pause state.
    pub fn seek(&mut self, position_secs: f64, now_secs: f64) {
        if !position_secs.is_finite() || !now_secs.is_finite() || self.identity.is_none() {
            return;
        }
        self.anchor_position_secs = clamp_position(position_secs, self.duration_secs);
        self.anchor_at_secs = now_secs;
        if self.state == PlaybackState::Playing && self.rate <= 0.0 {
            self.rate = 1.0;
        }
    }

    /// Clears the session (real source clear or stop).
    pub fn clear(&mut self) {
        self.state = PlaybackState::Stopped;
        self.identity = None;
        self.anchor_position_secs = 0.0;
        self.anchor_at_secs = 0.0;
        self.rate = 1.0;
        self.duration_secs = 0.0;
    }

    /// The current monotonic position at local time `now_secs`, clamped to the track.
    pub fn elapsed_at(&self, now_secs: f64) -> f64 {
        if self.state == PlaybackState::Stopped {
            return 0.0;
        }
        let delta = if now_secs.is_finite() {
            (now_secs - self.anchor_at_secs).max(0.0)
        } else {
            0.0
        };
        let advance = if self.state == PlaybackState::Playing {
            delta * self.rate
        } else {
            0.0
        };
        clamp_position(self.anchor_position_secs + advance, self.duration_secs)
    }

    /// Normalized progress in `0.0..=1.0` from the same clock as [`Self::elapsed_at`].
    pub fn progress_at(&self, now_secs: f64) -> f32 {
        crate::media::progress_fraction(self.elapsed_at(now_secs), self.duration_secs)
    }

    pub const fn state(&self) -> PlaybackState {
        self.state
    }

    pub const fn is_playing(&self) -> bool {
        matches!(self.state, PlaybackState::Playing)
    }

    pub fn is_active(&self) -> bool {
        self.identity.is_some() && self.state != PlaybackState::Stopped
    }

    pub fn identity(&self) -> Option<&str> {
        self.identity.as_deref()
    }

    pub const fn duration_secs(&self) -> f64 {
        self.duration_secs
    }

    pub const fn rate(&self) -> f64 {
        self.rate
    }
}

fn effective_rate(state: PlaybackState, rate: f64) -> f64 {
    if state != PlaybackState::Playing {
        return 0.0;
    }
    if rate.is_finite() && rate > 0.0 {
        rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
    } else {
        1.0
    }
}

fn clamp_duration(duration_secs: f64) -> f64 {
    if duration_secs.is_finite() && duration_secs > 0.0 {
        duration_secs
    } else {
        0.0
    }
}

fn clamp_position(position_secs: f64, duration_secs: f64) -> f64 {
    let base = if position_secs.is_finite() {
        position_secs.max(0.0)
    } else {
        0.0
    };
    let duration = clamp_duration(duration_secs);
    if duration > 0.0 {
        base.min(duration)
    } else {
        base
    }
}
