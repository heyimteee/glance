//! Shared contract for the native elapsed/seek layer over the notch media card.
//!
//! The expanded Rune card is static while a track plays: a 1 Hz full Rune/Metal frame is
//! expensive (Apple Silicon's AGX scratch pool spikes to ~135 MB), and the old 15 s cadence made
//! the label jump. Instead the UI reads this module's pure frame from the #28 [`PlaybackClock`]
//! and hands it to a tiny native `CATextLayer`/`CALayer` overlay. Nothing here touches Metal,
//! AppKit or a timer: the caller schedules the next update from [`next_update_due`].
//!
//! The style is deliberately a plain data struct. `glance-ui` fills it from its theme tokens and
//! hands it across, so `glance-macos` never imports the theme and a future restyle only edits
//! the UI-side theme function.

use crate::display::Rect;
use crate::media::{
    MediaTrack, PlaybackClock, PlaybackState, format_media_time, progress_fraction,
};

/// Native label/fill cadence while the clock is playing (`1 Hz`).
pub const NATIVE_MEDIA_TIME_TICK_SECS: f64 = 1.0;
/// Cadence that would be needed to keep a native layer moving during a drag (`4 Hz`).
///
/// The shipping path hides the native layer while the pointer drags and lets the existing
/// 120 Hz Rune `Live` seek preview take over, so this is only used by the planning helper and
/// its tests.
pub const NATIVE_MEDIA_TIME_SCRUB_TICK_SECS: f64 = 0.25;
/// Smallest delay the scheduler will arm, so a tick landing exactly on a whole second still
/// yields a real wake instead of a zero-length spin.
pub const NATIVE_MEDIA_TIME_MIN_DELAY_SECS: f64 = 0.05;
/// Guard added past each whole-second boundary so a floating-point `elapsed` a hair below the
/// boundary never schedules a second wake in the same second.
pub const NATIVE_MEDIA_TIME_BOUNDARY_GUARD_SECS: f64 = 0.002;
/// Slowest playback rate the native cadence divides by (`0.1×`).
pub const NATIVE_MEDIA_TIME_RATE_MIN: f64 = 0.1;
/// Fastest playback rate the native cadence divides by (`8×`).
pub const NATIVE_MEDIA_TIME_RATE_MAX: f64 = 8.0;

/// Clamps a provider playback rate into the range the native cadence can schedule.
///
/// Media seconds advance by this rate per wall second, so the delay to the next whole media
/// second is divided by it. Missing, paused (`0.0`) and non-finite rates fall back to `1×`
/// rather than arming an unbounded timer.
pub fn clamp_playback_rate(playback_rate: f64) -> f64 {
    if playback_rate.is_finite() && playback_rate > 0.0 {
        playback_rate.clamp(NATIVE_MEDIA_TIME_RATE_MIN, NATIVE_MEDIA_TIME_RATE_MAX)
    } else {
        1.0
    }
}

/// Straight sRGB components in `0.0..=1.0` for `CGColor`/`CALayer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RgbaSrgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl RgbaSrgb {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Clamps every channel into the device color space's valid range.
    pub fn clamped(self) -> Self {
        Self {
            r: self.r.clamp(0.0, 1.0),
            g: self.g.clamp(0.0, 1.0),
            b: self.b.clamp(0.0, 1.0),
            a: self.a.clamp(0.0, 1.0),
        }
    }
}

/// Theme/font values for the native layer, filled by `glance-ui`.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaTimeStyle {
    /// A CSS-like family name. Empty, `"System Font"` and `"system"` resolve to the macOS
    /// system UI font; any other name is tried first and falls back to the system font.
    pub font_family: String,
    pub font_size: f32,
    /// CSS-like weight (`400` regular, `500` medium, `600` semibold).
    pub font_weight: f32,
    pub elapsed_color: RgbaSrgb,
    pub duration_color: RgbaSrgb,
    pub fill_color: RgbaSrgb,
    pub thumb_color: RgbaSrgb,
    /// Height of the seek fill inside the interactive track (`3.0` pt in the current card).
    pub track_height: f32,
    /// Diameter of the native seek thumb (`8.0` pt in the current card).
    pub thumb_size: f32,
    /// Corner radius of the seek fill (`1.5` pt in the current card).
    pub corner_radius: f32,
}

impl Default for MediaTimeStyle {
    fn default() -> Self {
        Self {
            font_family: String::from("System Font"),
            font_size: 9.5,
            font_weight: 500.0,
            elapsed_color: RgbaSrgb::new(0.64, 0.63, 0.61, 1.0),
            duration_color: RgbaSrgb::new(0.43, 0.42, 0.40, 1.0),
            fill_color: RgbaSrgb::new(0.95, 0.95, 0.93, 0.84),
            thumb_color: RgbaSrgb::new(0.95, 0.95, 0.93, 1.0),
            track_height: 3.0,
            thumb_size: 8.0,
            corner_radius: 1.5,
        }
    }
}

/// Pure positions of the native layer pieces in overlay-window points (top-down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaTimeGeometry {
    /// The whole elapsed/seek/duration row; the native view's frame.
    pub scrubber: Rect,
    /// The fillable seek track inside `scrubber` (no hit padding).
    pub track: Rect,
    /// The elapsed label box (left of the seek track).
    pub elapsed: Rect,
    /// The duration label box (right of the seek track).
    pub duration: Rect,
}

impl MediaTimeGeometry {
    /// Derives label and track boxes from the laid-out scrubber row.
    ///
    /// The Rune row uses `justify_between` with a fixed label width, a fixed track width and two
    /// equal gaps, so the row rect plus those widths determine every native box exactly.
    pub fn from_scrubber_row(
        row: Rect,
        track_width: f32,
        label_width: f32,
        track_height: f32,
    ) -> Self {
        let width = row.width.max(0.0);
        let height = row.height.max(0.0);
        let label_w = label_width.clamp(0.0, width * 0.5);
        let track_w = track_width.clamp(0.0, (width - 2.0 * label_w).max(0.0));
        let gap = ((width - 2.0 * label_w - track_w) * 0.5).max(0.0);
        let track_x = row.x + label_w + gap;
        let track_h = track_height.clamp(0.0, height);
        Self {
            scrubber: Rect::new(row.x, row.y, width, height),
            track: Rect::new(track_x, row.y + (height - track_h) * 0.5, track_w, track_h),
            elapsed: Rect::new(row.x, row.y, label_w, height),
            duration: Rect::new(row.x + width - label_w, row.y, label_w, height),
        }
    }
}

/// One displayed native frame: formatted labels plus the raw clock values and progress.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaTimeFrame {
    pub elapsed_secs: f64,
    pub duration_secs: f64,
    pub progress: f32,
    pub elapsed_text: String,
    pub duration_text: String,
    pub playing: bool,
}

impl MediaTimeFrame {
    /// Reads the single monotonic clock at `now_secs`.
    ///
    /// A clock that has not seen this session (metadata-only startup) falls back to the track's
    /// own estimate rather than showing a fabricated `0:00`; a live clock wins otherwise.
    pub fn at(track: &MediaTrack, clock: &PlaybackClock, now_secs: f64) -> Self {
        let elapsed = if clock.is_active() {
            clock.elapsed_at(now_secs)
        } else {
            track.estimated_position_at(now_secs)
        };
        let duration = if track.duration_secs.is_finite() && track.duration_secs > 0.0 {
            track.duration_secs
        } else {
            clock.duration_secs()
        };
        Self {
            elapsed_secs: elapsed,
            duration_secs: duration,
            progress: progress_fraction(elapsed, duration),
            elapsed_text: format_media_time(elapsed),
            duration_text: format_media_time(duration),
            playing: track.playback_state == PlaybackState::Playing,
        }
    }
}

/// One update handed to the native overlay sink.
///
/// `Show` intentionally carries the full frame by value: it is produced at most once per whole
/// second, and boxing it would add an allocation to each tick for no benefit.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum MediaTimeUpdate {
    Show {
        style: MediaTimeStyle,
        geometry: MediaTimeGeometry,
        frame: MediaTimeFrame,
    },
    Hide,
}

/// Sink installed by the app; returns whether the native layer accepted the update (and is
/// therefore covering the Rune labels/fill). A `false` return keeps the Rune `Live` fallback
/// visible, so headless scenes and a failed native install never show a blank seek row.
pub type MediaTimeSink = std::sync::Arc<dyn Fn(MediaTimeUpdate) -> bool + Send + Sync>;

/// Next whole-second boundary of the displayed position in wall time, or a `4 Hz` tick while
/// scrubbing.
///
/// Media seconds advance `playback_rate` times faster (or slower) than wall seconds, so the
/// delay to the next whole media second is divided by the rate: `2×` arms a ~0.5 s tick and
/// `0.5×` arms a ~2 s tick. Without that division a `2×` label skips every other second while
/// a `0.5×` label wakes twice for an unchanged second. Whole-second scheduling still means
/// every wake lands exactly when the label must change. Paused or stopped playback returns
/// `None`: no timer is armed.
pub fn next_update_due(
    now_secs: f64,
    elapsed_secs: f64,
    playing: bool,
    scrubbing: bool,
    playback_rate: f64,
) -> Option<f64> {
    if !now_secs.is_finite() {
        return None;
    }
    if scrubbing {
        return Some(now_secs + NATIVE_MEDIA_TIME_SCRUB_TICK_SECS);
    }
    if !playing {
        return None;
    }
    let position = if elapsed_secs.is_finite() {
        elapsed_secs.max(0.0)
    } else {
        0.0
    };
    let fraction = position - position.floor();
    let media_delay = (1.0 - fraction).max(0.0);
    let wall_delay = media_delay / clamp_playback_rate(playback_rate);
    let delay = wall_delay + NATIVE_MEDIA_TIME_BOUNDARY_GUARD_SECS;
    Some(now_secs + delay.max(NATIVE_MEDIA_TIME_MIN_DELAY_SECS))
}

/// The whole-second boundary this frame's elapsed time is heading for, for tests and probes.
pub fn next_label_second(elapsed_secs: f64) -> u64 {
    if !elapsed_secs.is_finite() || elapsed_secs < 0.0 {
        return 0;
    }
    elapsed_secs.floor() as u64 + 1
}
