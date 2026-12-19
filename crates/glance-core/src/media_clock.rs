//! The single monotonic playback clock used for every elapsed/progress read.
//!
//! Glance anchors an observation at the instant it is **received** on the local monotonic
//! clock. The adapter's own `timestamp` is a **measurement instant**, not a metadata-change
//! time: its full age advances the position to receipt, however many minutes old it is.
//! Measurement age is never mixed into app time as a clock; it is bounded by time the source
//! was actually playing. The local anchor advances only while playing, resynchronizes on
//! play/pause/seek, and absorbs adapter jitter inside a small drift tolerance so the label
//! never rubber-bands between events.
//!
//! Age provenance is explicit ([`PlaybackObservationAge`]):
//!
//! - [`PlaybackObservationAge::Measured`] carries the provider's measurement age. A first
//!   sample (or new content) uses the full age. While the same content was already playing,
//!   the age is capped by the local playing episode plus receipt latency. A sample that
//!   follows a paused state is a resume: only local transport latency counts, never the
//!   pause interval embedded in the measurement age. A measured observation is authoritative
//!   and re-anchors on drift beyond [`DEFAULT_CLOCK_DRIFT_TOLERANCE`] in either direction.
//! - [`PlaybackObservationAge::Receipt`] has no provider measurement instant (AppleScript
//!   query start, adapter line without a timestamp). It advances by local capture latency
//!   only and keeps the stale-backward guard: a delayed sample may trail the running clock
//!   but cannot rewind it unless the provider itself seeks backwards.
//!
//! Paused observations never advance the position. Extrapolation clamps to the track
//! duration, never to a fixed age cap.
//!
//! Identity is a **provider-agnostic content description**: normalised title and artist,
//! album only when both sources report one, and duration as a compatibility check. The same
//! song moving between Apple Music, Spotify and browser/system media keeps one running
//! clock. A missing position is represented as [`None`] and never anchors a playing song at
//! `0:00`.

use std::time::Duration;

use crate::media::{MediaTrack, PlaybackState};
use crate::media_artwork::normalize_identity_text;

/// Drift below this is adapter jitter; keep the locally advanced clock instead of jumping.
pub const DEFAULT_CLOCK_DRIFT_TOLERANCE: Duration = Duration::from_millis(350);

/// Duration difference within which two providers are reporting the same recording.
///
/// Providers round and sometimes omit duration. Duration is a compatibility check, not part
/// of the identity key: a missing duration matches anything, and a difference of up to two
/// seconds is the same recording.
pub const CONTENT_DURATION_TOLERANCE: Duration = Duration::from_secs(2);

/// Provider-reported backward jump that is treated as a real seek instead of a stale sample.
///
/// A delayed snapshot can report a position seconds behind the running clock without any
/// user action; its own consecutive reports still moved forward. A provider that reports a
/// large backward discontinuity is seeking.
pub const DEFAULT_SEEK_REWIND_TOLERANCE: Duration = Duration::from_secs(2);

/// Slowest playback rate the shared clock/label policy extrapolates (`0.1×`).
pub const MIN_PLAYBACK_RATE: f64 = 0.1;
/// Fastest playback rate the shared clock/label policy extrapolates (`8×`).
pub const MAX_PLAYBACK_RATE: f64 = 8.0;

/// Clamps a provider playback rate into the single range shared by the clock, the label
/// schedule and the native compact tick.
///
/// Media seconds advance by this rate per wall second. Missing (`0.0`), negative and
/// non-finite rates fall back to `1×` rather than freezing the clock or arming an
/// unbounded/zero-length timer.
pub fn clamp_playback_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate > 0.0 {
        rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
    } else {
        1.0
    }
}

/// Provider-agnostic description of the content that owns the clock.
///
/// Title and artist are the identity. Album only distinguishes when **both** sides report
/// one, so a source that omits album cannot split the same song. Duration is a compatibility
/// check rather than a key: missing durations match anything and providers within
/// [`CONTENT_DURATION_TOLERANCE`] are the same recording.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackContent {
    title: String,
    artist: String,
    album: String,
    duration_secs: Option<f64>,
}

impl PlaybackContent {
    /// Normalises a provider track into its clock identity.
    pub fn from_track(track: &MediaTrack) -> Self {
        let mut content = Self::new(
            &track.title,
            &track.artist,
            &track.album,
            track.duration_secs,
        );
        if content.title.is_empty() && content.artist.is_empty() {
            content.title = normalize_identity_text(&track.track_id);
        }
        content
    }

    /// Builds a normalised content description. `duration_secs <= 0` means unknown.
    pub fn new(title: &str, artist: &str, album: &str, duration_secs: f64) -> Self {
        Self {
            title: normalize_identity_text(title),
            artist: normalize_identity_text(artist),
            album: normalize_identity_text(album),
            duration_secs: (duration_secs.is_finite() && duration_secs > 0.0)
                .then_some(duration_secs),
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn artist(&self) -> &str {
        &self.artist
    }

    pub fn album(&self) -> &str {
        &self.album
    }

    pub fn duration_secs(&self) -> Option<f64> {
        self.duration_secs
    }

    /// Whether two provider descriptions can be the same playing song.
    pub fn is_same_content(&self, other: &Self) -> bool {
        if self.title != other.title || self.artist != other.artist {
            return false;
        }
        if !self.album.is_empty() && !other.album.is_empty() && self.album != other.album {
            return false;
        }
        match (self.duration_secs, other.duration_secs) {
            (Some(mine), Some(theirs)) => {
                (mine - theirs).abs() <= CONTENT_DURATION_TOLERANCE.as_secs_f64()
            }
            _ => true,
        }
    }

    /// Keeps the most specific fields when a compatible source omits them.
    fn merge_compatible(&mut self, other: &Self) {
        if self.album.is_empty() {
            self.album.clone_from(&other.album);
        }
        if self.duration_secs.is_none() {
            self.duration_secs = other.duration_secs;
        }
    }
}

/// Provenance of the age applied to one observation's position.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PlaybackObservationAge {
    /// No provider measurement instant is available. The captured age passed to
    /// [`PlaybackClock::observe_captured`] is the only known position age (local capture to
    /// receipt), and the stale-backward guard remains in force.
    #[default]
    Receipt,
    /// The provider reported a measurement instant, and the position was measured this many
    /// seconds before the local receipt instant. This age counts only time the source was
    /// actually playing before it is applied.
    Measured(f64),
}

/// One media observation as delivered by a provider.
///
/// A different `content` always re-anchors. `position_secs` is [`None`] when the provider
/// could not read a position; an unknown position never resets a healthy clock or anchors a
/// new song at zero.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackObservation {
    pub content: PlaybackContent,
    pub position_secs: Option<f64>,
    pub duration_secs: f64,
    pub playback_state: PlaybackState,
    pub rate: f64,
    /// Whether the position carries a provider measurement age or only local receipt latency.
    pub age: PlaybackObservationAge,
}

/// Monotonic playback position anchored at the local receipt time of the latest snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackClock {
    state: PlaybackState,
    content: Option<PlaybackContent>,
    anchor_position_secs: f64,
    anchor_at_secs: f64,
    /// Local monotonic instant where the current content's continuous playing episode began.
    ///
    /// For a first measured sample this is inferred as `receipt - measured_age` (the
    /// measurement instant on the app clock). Resuming from pause starts a new episode at
    /// receipt. It bounds a later measurement age to time the source was actually playing.
    playing_since_secs: Option<f64>,
    /// Whether `anchor_position_secs` came from a real provider measurement.
    position_known: bool,
    /// Last position the provider itself reported for the current content.
    last_reported_position_secs: Option<f64>,
    rate: f64,
    duration_secs: f64,
    drift_tolerance_secs: f64,
    seek_rewind_tolerance_secs: f64,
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
            content: None,
            anchor_position_secs: 0.0,
            anchor_at_secs: 0.0,
            playing_since_secs: None,
            position_known: false,
            last_reported_position_secs: None,
            rate: 1.0,
            duration_secs: 0.0,
            drift_tolerance_secs: DEFAULT_CLOCK_DRIFT_TOLERANCE.as_secs_f64(),
            seek_rewind_tolerance_secs: DEFAULT_SEEK_REWIND_TOLERANCE.as_secs_f64(),
        }
    }

    /// Test/advanced seam: a custom drift tolerance (`350 ms` in production).
    pub fn with_drift_tolerance(tolerance: Duration) -> Self {
        let mut clock = Self::new();
        clock.drift_tolerance_secs = tolerance.as_secs_f64();
        clock
    }

    /// Applies an observation captured now (age `0`) and anchors it at `now_secs`.
    pub fn observe(&mut self, observed: PlaybackObservation, now_secs: f64) {
        self.observe_captured(observed, 0.0, now_secs);
    }

    /// Applies an observation whose capture started `captured_age_secs` ago.
    ///
    /// The position is advanced to the local receipt instant before anchoring, so an
    /// AppleScript/`get` query that took 400 ms does not display a 400 ms-old position.
    ///
    /// [`PlaybackObservationAge::Receipt`] observations use `captured_age_secs` as the
    /// position age. [`PlaybackObservationAge::Measured`] observations carry their provider
    /// measurement age themselves; `captured_age_secs` is then the local capture-to-receipt
    /// latency used to bound playing time and advance a resume sample.
    pub fn observe_captured(
        &mut self,
        observed: PlaybackObservation,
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

        let content = observed.content;
        let rate = effective_rate(observed.playback_state, observed.rate);
        let duration_secs = clamp_duration(observed.duration_secs);
        let same_content = self
            .content
            .as_ref()
            .is_some_and(|current| current.is_same_content(&content));
        let same_state = self.state == observed.playback_state;
        let same_rate = (self.rate - rate).abs() < 1e-3;
        let latency = if captured_age_secs.is_finite() {
            captured_age_secs.max(0.0)
        } else {
            0.0
        };
        // A non-finite measured age is malformed; fall back to receipt latency instead of
        // seeking the label anywhere.
        let measured_age_secs = match observed.age {
            PlaybackObservationAge::Measured(age) if age.is_finite() => Some(age.max(0.0)),
            PlaybackObservationAge::Measured(_) | PlaybackObservationAge::Receipt => None,
        };

        let Some(observed_position_secs) = observed.position_secs else {
            self.duration_secs = duration_secs;
            if !same_content {
                // A new song with no position: adopt its content but never anchor it at 0.
                // The first real measurement starts the new clock.
                self.content = Some(content);
                self.state = observed.playback_state;
                self.anchor_position_secs = 0.0;
                self.anchor_at_secs = now_secs;
                self.position_known = false;
                self.last_reported_position_secs = None;
                self.rate = rate;
                self.playing_since_secs =
                    (observed.playback_state == PlaybackState::Playing).then_some(now_secs);
            } else if !same_state || !same_rate {
                // The same song's position is unknown, but a real state/rate change still
                // freezes or resumes the locally advanced clock instead of jumping to 0.
                let current = self.elapsed_at(now_secs);
                self.anchor_position_secs = current;
                self.anchor_at_secs = now_secs;
                self.state = observed.playback_state;
                self.rate = rate;
                if observed.playback_state == PlaybackState::Playing {
                    self.playing_since_secs = Some(now_secs);
                } else {
                    self.playing_since_secs = None;
                }
            }
            return;
        };
        if !observed_position_secs.is_finite() {
            // A malformed timing update must never reset a healthy clock.
            return;
        }

        // An age may only count time the source was actually playing:
        // - paused samples never advance;
        // - a measured sample after a pause is a resume: only local transport latency counts;
        // - while the same content was already playing with a known anchor, the measurement
        //   age cannot exceed the local playing episode plus this capture's receipt latency;
        // - a first real position (new content, or after a metadata-only snapshot) uses the
        //   full measurement age.
        let resumed_from_pause = same_content && self.state == PlaybackState::Paused;
        let had_playing_anchor =
            same_content && self.state == PlaybackState::Playing && self.position_known;
        let age = match (observed.playback_state, measured_age_secs) {
            (PlaybackState::Playing, Some(measured)) => {
                if !same_content {
                    measured
                } else if resumed_from_pause {
                    latency
                } else if had_playing_anchor {
                    let playing_for = self
                        .playing_since_secs
                        .map(|playing_since| (now_secs - playing_since).max(0.0))
                        .unwrap_or(0.0);
                    measured.min(playing_for + latency)
                } else {
                    measured
                }
            }
            (PlaybackState::Playing, None) => latency,
            (PlaybackState::Paused | PlaybackState::Stopped, _) => 0.0,
        };
        let receipt_position = if observed.playback_state == PlaybackState::Playing {
            observed_position_secs + age * rate
        } else {
            observed_position_secs
        };
        let position = clamp_position(receipt_position, duration_secs);
        let current = self.elapsed_at(now_secs);
        // Positive drift means the provider's report sits behind the locally advanced clock.
        let drift = current - position;

        self.duration_secs = duration_secs;

        let measured_authoritative = measured_age_secs.is_some();
        let content_or_position_changed = !same_content || !self.position_known;
        let state_or_rate_changed = !same_state || !same_rate;
        let forward_drift = drift.is_finite() && drift < -self.drift_tolerance_secs;
        let backward_drift = drift.is_finite() && drift > self.drift_tolerance_secs;
        // A delayed receipt-aged sample can trail the clock by seconds while the provider
        // never sought: its own consecutive reports still moved forward. Only a large
        // backward jump in the provider's own timeline is a real seek. A sample carrying a
        // real measurement instant is authoritative in both directions.
        let provider_rewound = self
            .last_reported_position_secs
            .is_some_and(|last| last - observed_position_secs > self.seek_rewind_tolerance_secs);

        let should_anchor = content_or_position_changed
            || state_or_rate_changed
            || !drift.is_finite()
            || (measured_authoritative && drift.abs() > self.drift_tolerance_secs)
            || (!measured_authoritative && forward_drift)
            || (!measured_authoritative && backward_drift && provider_rewound);

        if !same_content {
            self.content = Some(content);
        } else if let Some(current) = self.content.as_mut() {
            current.merge_compatible(&content);
        }
        if content_or_position_changed {
            self.position_known = true;
        }
        if should_anchor {
            self.state = observed.playback_state;
            self.anchor_position_secs = position;
            self.anchor_at_secs = now_secs;
            self.rate = rate;
        }
        if observed.playback_state == PlaybackState::Playing {
            if !had_playing_anchor {
                // A new measured episode begins where the measurement says playback began;
                // a resume begins at receipt; a first real position after a metadata-only
                // snapshot is inferred from its measurement too.
                self.playing_since_secs = Some(if resumed_from_pause {
                    now_secs
                } else {
                    now_secs - age
                });
            } else if self.playing_since_secs.is_none() {
                self.playing_since_secs = Some(now_secs - age);
            }
        } else {
            self.playing_since_secs = None;
        }
        self.last_reported_position_secs = Some(observed_position_secs);
    }

    /// Starts or resumes local advance at the current position.
    pub fn play(&mut self, now_secs: f64) {
        if self.state == PlaybackState::Playing || self.content.is_none() || !now_secs.is_finite() {
            return;
        }
        self.anchor_position_secs = self.elapsed_at(now_secs);
        self.anchor_at_secs = now_secs;
        self.state = PlaybackState::Playing;
        self.playing_since_secs = Some(now_secs);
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
        self.playing_since_secs = None;
    }

    /// Resynchronizes immediately to a user seek, keeping the current play/pause state.
    pub fn seek(&mut self, position_secs: f64, now_secs: f64) {
        if !position_secs.is_finite() || !now_secs.is_finite() || self.content.is_none() {
            return;
        }
        let clamped = clamp_position(position_secs, self.duration_secs);
        self.anchor_position_secs = clamped;
        self.anchor_at_secs = now_secs;
        self.position_known = true;
        self.last_reported_position_secs = Some(clamped);
        if self.state == PlaybackState::Playing {
            if self.rate <= 0.0 {
                self.rate = 1.0;
            }
            if self.playing_since_secs.is_none() {
                self.playing_since_secs = Some(now_secs);
            }
        }
    }

    /// Clears the session (real source clear or stop).
    pub fn clear(&mut self) {
        self.state = PlaybackState::Stopped;
        self.content = None;
        self.anchor_position_secs = 0.0;
        self.anchor_at_secs = 0.0;
        self.playing_since_secs = None;
        self.position_known = false;
        self.last_reported_position_secs = None;
        self.rate = 1.0;
        self.duration_secs = 0.0;
    }

    /// The current monotonic position at local time `now_secs`, clamped to the track.
    ///
    /// A session whose position has never been measured returns `0.0` and reports
    /// [`Self::position_known`] `false`; callers that can show "unknown" should use that.
    pub fn elapsed_at(&self, now_secs: f64) -> f64 {
        if self.state == PlaybackState::Stopped || !self.position_known {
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
        self.content.is_some() && self.state != PlaybackState::Stopped
    }

    /// The content currently owning the clock.
    pub fn content(&self) -> Option<&PlaybackContent> {
        self.content.as_ref()
    }

    /// Whether `content` is compatible with the clock's current song.
    pub fn matches_content(&self, content: &PlaybackContent) -> bool {
        self.content
            .as_ref()
            .is_some_and(|current| current.is_same_content(content))
    }

    /// Whether the current anchor came from a real provider position measurement.
    pub const fn position_known(&self) -> bool {
        self.position_known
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
    clamp_playback_rate(rate)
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
