//! Playback truth: one monotonic clock anchored at local receipt.
//!
//! The adapter's own `timestamp` is never used as time. Every observation is
//! stamped with the local monotonic clock when it reaches Glance, and the clock
//! advances locally only while playing.

use std::time::Duration;

use glance_core::media::{
    DEFAULT_CLOCK_DRIFT_TOLERANCE, PlaybackClock, PlaybackObservation, PlaybackState,
};

fn observation<'a>(
    identity: &'a str,
    position_secs: f64,
    duration_secs: f64,
    state: PlaybackState,
    rate: f64,
) -> PlaybackObservation<'a> {
    PlaybackObservation {
        identity,
        position_secs,
        duration_secs,
        playback_state: state,
        rate,
    }
}

fn playing<'a>(
    identity: &'a str,
    position_secs: f64,
    duration_secs: f64,
) -> PlaybackObservation<'a> {
    observation(
        identity,
        position_secs,
        duration_secs,
        PlaybackState::Playing,
        1.0,
    )
}

#[test]
fn playing_advances_locally_from_the_receipt_anchor_not_the_adapter_timestamp() {
    let mut clock = PlaybackClock::new();
    // A snapshot that says 0:36 was received at local monotonic 100.0.
    clock.observe(playing("track-a", 36.0, 300.0), 100.0);

    assert!((clock.elapsed_at(100.0) - 36.0).abs() < 1e-9);
    assert!((clock.elapsed_at(100.5) - 36.5).abs() < 1e-9);
    assert!((clock.elapsed_at(130.0) - 66.0).abs() < 1e-9);
    assert_eq!(clock.state(), PlaybackState::Playing);
    assert!(clock.is_playing());
}

#[test]
fn receipt_age_advances_the_observation_to_the_local_receipt_instant() {
    let mut clock = PlaybackClock::new();
    // Native players capture position when the query starts; the answer lands 0.4 s later.
    // Anchoring at receipt means the position must be advanced by that measured age.
    clock.observe_captured(playing("track-a", 30.0, 180.0), 0.4, 100.0);
    assert!((clock.elapsed_at(100.0) - 30.4).abs() < 1e-9);
    assert!((clock.elapsed_at(101.0) - 31.4).abs() < 1e-9);
}

#[test]
fn pause_freezes_the_position_and_resume_continues_from_it() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 10.0, 180.0), 100.0);
    clock.pause(105.0);
    assert_eq!(clock.state(), PlaybackState::Paused);
    assert!((clock.elapsed_at(105.0) - 15.0).abs() < 1e-9);
    // Wall time passing while paused never advances the label.
    assert!((clock.elapsed_at(500.0) - 15.0).abs() < 1e-9);

    clock.play(500.0);
    assert!((clock.elapsed_at(500.0) - 15.0).abs() < 1e-9);
    assert!((clock.elapsed_at(502.0) - 17.0).abs() < 1e-9);
}

#[test]
fn seek_resyncs_immediately_in_both_playing_and_paused_states() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 0.0, 180.0), 100.0);
    assert!((clock.elapsed_at(110.0) - 10.0).abs() < 1e-9);

    clock.seek(90.0, 110.0);
    assert!((clock.elapsed_at(110.0) - 90.0).abs() < 1e-9);
    assert!((clock.elapsed_at(112.0) - 92.0).abs() < 1e-9);

    clock.pause(112.0);
    clock.seek(20.0, 112.0);
    assert!((clock.elapsed_at(200.0) - 20.0).abs() < 1e-9);
}

#[test]
fn sparse_playback_rate_is_applied_to_local_advance() {
    let mut clock = PlaybackClock::new();
    clock.observe(
        observation("podcast", 10.0, 3_600.0, PlaybackState::Playing, 1.5),
        100.0,
    );
    assert!((clock.elapsed_at(110.0) - 25.0).abs() < 1e-9);

    // A missing/zero rate on a playing snapshot is treated as normal speed.
    clock.observe(
        observation("podcast", 40.0, 3_600.0, PlaybackState::Playing, 0.0),
        120.0,
    );
    assert!((clock.elapsed_at(121.0) - 41.0).abs() < 1e-9);
}

#[test]
fn adapter_jitter_within_the_drift_tolerance_never_rubber_bands_the_label() {
    assert_eq!(DEFAULT_CLOCK_DRIFT_TOLERANCE, Duration::from_millis(350));
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 30.0, 180.0), 100.0);

    // A sparse snapshot 0.2 s behind the local expectation is adapter jitter: keep the
    // locally advanced clock instead of jumping backwards.
    clock.observe(playing("track-a", 30.18, 180.0), 100.2);
    assert!((clock.elapsed_at(100.2) - 30.2).abs() < 1e-9);
    assert!((clock.elapsed_at(101.0) - 31.0).abs() < 1e-9);

    // A real disagreement beyond the threshold re-anchors to observed truth.
    clock.observe(playing("track-a", 40.0, 180.0), 110.0);
    assert!((clock.elapsed_at(110.0) - 40.0).abs() < 1e-9);
}

#[test]
fn identity_change_resyncs_even_when_the_position_is_close() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 60.0, 300.0), 100.0);
    assert!((clock.elapsed_at(110.0) - 70.0).abs() < 1e-9);

    clock.observe(playing("track-b", 0.0, 200.0), 110.0);
    assert!((clock.elapsed_at(110.0) - 0.0).abs() < 1e-9);
    assert!((clock.elapsed_at(111.0) - 1.0).abs() < 1e-9);
}

#[test]
fn stale_clock_never_rewinds_and_duration_clamps_cleanly() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 10.0, 60.0), 100.0);
    // A caller passing an earlier instant cannot move the label backwards.
    assert!((clock.elapsed_at(99.0) - 10.0).abs() < 1e-9);
    // Duration clamps, including after a long gap without adapter events.
    assert!((clock.elapsed_at(1_000.0) - 60.0).abs() < 1e-9);

    // Invalid duration and non-finite observations degrade safely.
    clock.observe(playing("track-a", f64::NAN, f64::NAN), 1_100.0);
    assert!(clock.elapsed_at(1_100.0).is_finite());
    assert_eq!(clock.progress_at(1_100.0), 1.0);
}

#[test]
fn stopped_clears_the_session_and_reports_zero() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 42.0, 180.0), 100.0);
    clock.observe(
        observation("track-a", 42.0, 180.0, PlaybackState::Stopped, 0.0),
        101.0,
    );
    assert_eq!(clock.state(), PlaybackState::Stopped);
    assert_eq!(clock.elapsed_at(200.0), 0.0);
    assert!(clock.identity().is_none());
}

#[test]
fn progress_fraction_uses_the_same_clock_as_elapsed_time() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 45.0, 180.0), 100.0);
    assert!((clock.progress_at(100.0) - 0.25).abs() < 1e-6);
    assert!((clock.progress_at(190.0) - 0.75).abs() < 1e-6);
}
