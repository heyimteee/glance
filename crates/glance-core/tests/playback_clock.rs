//! Playback truth: one monotonic clock anchored at local receipt.
//!
//! The adapter's own `timestamp` is never used as time. Every observation is
//! stamped with the local monotonic clock when it reaches Glance, and the clock
//! advances locally only while playing.

use std::time::Duration;

use glance_core::media::{
    CONTENT_DURATION_TOLERANCE, DEFAULT_CLOCK_DRIFT_TOLERANCE, PlaybackClock, PlaybackContent,
    PlaybackObservation, PlaybackObservationAge, PlaybackState,
};

fn observation(
    title: &str,
    position_secs: Option<f64>,
    duration_secs: f64,
    state: PlaybackState,
    rate: f64,
) -> PlaybackObservation {
    PlaybackObservation {
        content: PlaybackContent::new(title, "M83", "Hurry Up", duration_secs),
        position_secs,
        duration_secs,
        playback_state: state,
        rate,
        age: PlaybackObservationAge::Receipt,
    }
}

fn measured(
    title: &str,
    position_secs: f64,
    duration_secs: f64,
    measured_age_secs: f64,
    state: PlaybackState,
) -> PlaybackObservation {
    PlaybackObservation {
        content: PlaybackContent::new(title, "M83", "Hurry Up", duration_secs),
        position_secs: Some(position_secs),
        duration_secs,
        playback_state: state,
        rate: if state == PlaybackState::Playing {
            1.0
        } else {
            0.0
        },
        age: PlaybackObservationAge::Measured(measured_age_secs),
    }
}

fn playing(title: &str, position_secs: f64, duration_secs: f64) -> PlaybackObservation {
    observation(
        title,
        Some(position_secs),
        duration_secs,
        PlaybackState::Playing,
        1.0,
    )
}

fn playing_unknown(title: &str, duration_secs: f64) -> PlaybackObservation {
    observation(title, None, duration_secs, PlaybackState::Playing, 1.0)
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
        observation("podcast", Some(10.0), 3_600.0, PlaybackState::Playing, 1.5),
        100.0,
    );
    assert!((clock.elapsed_at(110.0) - 25.0).abs() < 1e-9);

    // A missing/zero rate on a playing snapshot is treated as normal speed.
    clock.observe(
        observation("podcast", Some(40.0), 3_600.0, PlaybackState::Playing, 0.0),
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
        observation("track-a", Some(42.0), 180.0, PlaybackState::Stopped, 0.0),
        101.0,
    );
    assert_eq!(clock.state(), PlaybackState::Stopped);
    assert_eq!(clock.elapsed_at(200.0), 0.0);
    assert!(clock.content().is_none());
}

#[test]
fn progress_fraction_uses_the_same_clock_as_elapsed_time() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 45.0, 180.0), 100.0);
    assert!((clock.progress_at(100.0) - 0.25).abs() < 1e-6);
    assert!((clock.progress_at(190.0) - 0.75).abs() < 1e-6);
}

#[test]
fn an_unknown_position_keeps_the_running_clock_for_the_same_content() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 30.0, 180.0), 100.0);

    // AppleScript's `player position` failed, so the refresh is metadata-only for the
    // song that is already playing. It must not look like a seek to 0:00.
    clock.observe(playing_unknown("track-a", 180.0), 101.0);
    assert!(clock.position_known());
    assert!((clock.elapsed_at(101.0) - 31.0).abs() < 1e-9);
    assert!((clock.elapsed_at(111.0) - 41.0).abs() < 1e-9);
}

#[test]
fn a_new_song_with_an_unknown_position_starts_from_its_first_known_position() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 60.0, 180.0), 100.0);
    assert!((clock.elapsed_at(110.0) - 70.0).abs() < 1e-9);

    // A new song arrives without a position. The previous song's elapsed time must not
    // carry over, and the missing position must not anchor the new song at 0:00.
    clock.observe(playing_unknown("track-b", 200.0), 110.0);
    assert_eq!(clock.content().map(PlaybackContent::title), Some("track-b"));
    assert!(!clock.position_known());

    // The first real measurement anchors the new song; time before it is not invented.
    clock.observe(playing("track-b", 12.0, 200.0), 114.0);
    assert!(clock.position_known());
    assert!((clock.elapsed_at(114.0) - 12.0).abs() < 1e-9);
    assert!((clock.elapsed_at(116.0) - 14.0).abs() < 1e-9);
}

#[test]
fn a_stale_backward_sample_never_rewinds_the_clock() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 60.0, 300.0), 100.0);
    assert!((clock.elapsed_at(110.0) - 70.0).abs() < 1e-9);

    // A delayed adapter snapshot still reports where playback was ten seconds ago. The
    // provider did not seek (its own consecutive reports moved forward), so the running
    // clock must not jump backwards.
    clock.observe(playing("track-a", 60.4, 300.0), 110.0);
    assert!((clock.elapsed_at(110.0) - 70.0).abs() < 1e-9);
    assert!((clock.elapsed_at(111.0) - 71.0).abs() < 1e-9);
}

// REG-005: see docs/regressions.md
#[test]
fn a_real_backward_seek_reanchors_the_clock() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 60.0, 300.0), 100.0);

    // The provider itself jumped backwards by an amount no stale sample would show.
    clock.observe(playing("track-a", 5.0, 300.0), 110.0);
    assert!((clock.elapsed_at(110.0) - 5.0).abs() < 1e-9);
    assert!((clock.elapsed_at(111.0) - 6.0).abs() < 1e-9);
}

#[test]
fn content_matching_treats_album_and_duration_as_compatibility_not_identity() {
    assert_eq!(CONTENT_DURATION_TOLERANCE, Duration::from_secs(2));
    let native = PlaybackContent::new("Midnight City", "M83", "Hurry Up", 243.0);

    // A source that reports neither album nor duration is still the same song.
    let bare = PlaybackContent::new("Midnight City", "M83", "", 0.0);
    assert!(native.is_same_content(&bare));
    assert!(bare.is_same_content(&native));

    // Provider rounding within two seconds is the same recording.
    let rounded = PlaybackContent::new("Midnight City", "M83", "Hurry Up", 242.6);
    assert!(native.is_same_content(&rounded));

    // Album only distinguishes when both sides report one.
    let other_album = PlaybackContent::new("Midnight City", "M83", "Other", 243.0);
    assert!(!native.is_same_content(&other_album));

    // A large duration difference is a different recording.
    let different_recording = PlaybackContent::new("Midnight City", "M83", "Hurry Up", 180.0);
    assert!(!native.is_same_content(&different_recording));
}

#[test]
fn a_minutes_old_measurement_advances_by_its_full_measured_age() {
    // Live Helium/YouTube evidence: elapsed 503.49 s, measurement stamp 427.37 s old.
    // The label must read 15:30.86, not 8:23.49.
    let mut clock = PlaybackClock::new();
    clock.observe_captured(
        measured("track-a", 503.49, 1_420.0, 427.37, PlaybackState::Playing),
        0.05,
        1_000.0,
    );

    assert!((clock.elapsed_at(1_000.0) - 930.86).abs() < 1e-6);
    assert!((clock.elapsed_at(1_001.0) - 931.86).abs() < 1e-6);
}

#[test]
fn a_stale_measurement_keeps_ticking_with_repeated_identical_samples() {
    let mut clock = PlaybackClock::new();
    clock.observe_captured(
        measured("track-a", 503.49, 1_420.0, 427.37, PlaybackState::Playing),
        0.05,
        1_000.0,
    );
    assert!((clock.elapsed_at(1_000.0) - 930.86).abs() < 1e-6);

    // Chromium republishes the same elapsedTime and timestamp while playing; only the
    // measurement age at receipt grows. The label must keep advancing 1 s/s without a
    // jump or a backward correction.
    for second in 1..=420 {
        let now = 1_000.0 + f64::from(second);
        let age = 427.37 + f64::from(second);
        clock.observe_captured(
            measured("track-a", 503.49, 1_420.0, age, PlaybackState::Playing),
            0.05,
            now,
        );
        let expected = 930.86 + f64::from(second);
        assert!(
            (clock.elapsed_at(now) - expected).abs() < 1e-6,
            "at +{second} s expected {expected}, got {}",
            clock.elapsed_at(now)
        );
    }
}

// REG-004: see docs/regressions.md
#[test]
fn a_resume_sample_carrying_the_pause_timestamp_does_not_add_the_pause() {
    let mut clock = PlaybackClock::new();
    clock.observe_captured(
        measured("track-a", 30.0, 300.0, 0.0, PlaybackState::Playing),
        0.0,
        100.0,
    );
    clock.observe_captured(
        measured("track-a", 40.0, 300.0, 0.0, PlaybackState::Paused),
        0.0,
        110.0,
    );
    assert!((clock.elapsed_at(200.0) - 40.0).abs() < 1e-9);

    // The source republishes the paused position with the PAUSE instant's timestamp
    // (age 2 s). Only local transport latency may advance a resume sample.
    clock.observe_captured(
        measured("track-a", 40.0, 300.0, 2.0, PlaybackState::Playing),
        0.1,
        112.0,
    );
    assert!((clock.elapsed_at(112.0) - 40.1).abs() < 1e-9);
    assert!((clock.elapsed_at(113.0) - 41.1).abs() < 1e-9);
}

// REG-004: see docs/regressions.md
#[test]
fn a_resume_after_a_long_pause_never_adds_the_pause_interval() {
    let mut clock = PlaybackClock::new();
    clock.observe_captured(
        measured("track-a", 30.0, 300.0, 0.0, PlaybackState::Playing),
        0.0,
        100.0,
    );
    clock.observe_captured(
        measured("track-a", 40.0, 300.0, 0.0, PlaybackState::Paused),
        0.0,
        110.0,
    );

    // 30 s later the resume sample's timestamp is still the pause instant.
    clock.observe_captured(
        measured("track-a", 40.0, 300.0, 30.0, PlaybackState::Playing),
        0.1,
        140.0,
    );
    assert!((clock.elapsed_at(140.0) - 40.1).abs() < 1e-9);
    assert!((clock.elapsed_at(141.0) - 41.1).abs() < 1e-9);
}

// REG-005: see docs/regressions.md
#[test]
fn an_authoritative_measured_sample_reanchors_a_clock_that_is_ahead() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 30.0, 300.0), 100.0);
    assert!((clock.elapsed_at(110.0) - 40.0).abs() < 1e-9);

    // A fresh measurement says playback is at 38 s. The local clock is 2 s ahead, which
    // is real drift, not adapter jitter: measured truth wins in both directions.
    clock.observe_captured(
        measured("track-a", 38.0, 300.0, 0.0, PlaybackState::Playing),
        0.0,
        110.0,
    );
    assert!((clock.elapsed_at(110.0) - 38.0).abs() < 1e-9);
    assert!((clock.elapsed_at(111.0) - 39.0).abs() < 1e-9);
}

#[test]
fn a_receipt_aged_sample_one_second_behind_is_still_ignored() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 60.0, 300.0), 100.0);
    assert!((clock.elapsed_at(110.0) - 70.0).abs() < 1e-9);

    // No provider measurement timestamp: the stale-backward guard still applies.
    clock.observe(playing("track-a", 69.0, 300.0), 110.0);
    assert!((clock.elapsed_at(110.0) - 70.0).abs() < 1e-9);
    assert!((clock.elapsed_at(111.0) - 71.0).abs() < 1e-9);
}

#[test]
fn the_first_real_measurement_after_a_metadata_only_snapshot_uses_its_full_age() {
    let mut clock = PlaybackClock::new();
    // A browser/media update carries metadata but no elapsed time: the new song is adopted
    // with an unknown position, so there is no local playing episode to cap against yet.
    clock.observe(playing_unknown("track-a", 1_420.0), 100.0);
    assert!(!clock.position_known());

    clock.observe_captured(
        measured("track-a", 503.49, 1_420.0, 427.37, PlaybackState::Playing),
        0.05,
        101.0,
    );
    assert!((clock.elapsed_at(101.0) - 930.86).abs() < 1e-6);
    assert!((clock.elapsed_at(102.0) - 931.86).abs() < 1e-6);
}

#[test]
fn a_measured_age_past_the_duration_clamps_at_the_track_end() {
    let mut clock = PlaybackClock::new();
    clock.observe_captured(
        measured("track-a", 100.0, 180.0, 200.0, PlaybackState::Playing),
        0.0,
        100.0,
    );
    assert!((clock.elapsed_at(100.0) - 180.0).abs() < 1e-9);
    assert!((clock.elapsed_at(101.0) - 180.0).abs() < 1e-9);
}

#[test]
fn a_state_change_reanchors_even_when_the_reported_position_is_behind() {
    let mut clock = PlaybackClock::new();
    clock.observe(playing("track-a", 60.0, 180.0), 100.0);

    // Paused at 60.5 from the provider's point of view, while the local clock had
    // advanced to 70: the state change is real playback truth and must win.
    clock.observe(
        observation("track-a", Some(60.5), 180.0, PlaybackState::Paused, 0.0),
        110.0,
    );
    assert!(!clock.is_playing());
    assert!((clock.elapsed_at(110.0) - 60.5).abs() < 1e-9);
    assert!((clock.elapsed_at(200.0) - 60.5).abs() < 1e-9);
}
