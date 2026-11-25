//! Native elapsed/seek layer contract: frame truth, clamp/seek resync, cadence and geometry.
//!
//! These are pure tests: no AppKit, no timer and no GPU. They prove the values the native
//! layer renders and exactly when the UI arms its next 1 Hz wake.

use glance_core::display::Rect;
use glance_core::media::{
    MediaProvider, MediaTrack, PlaybackClock, PlaybackObservation, PlaybackState, RepeatMode,
};
use glance_core::media_time::{
    MediaTimeFrame, MediaTimeGeometry, MediaTimeStyle, NATIVE_MEDIA_TIME_SCRUB_TICK_SECS,
    NATIVE_MEDIA_TIME_TICK_SECS, next_label_second, next_update_due,
};

fn track(state: PlaybackState, position_secs: f64) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::Spotify,
        source_bundle_id: Some("com.spotify.client".into()),
        source_label: "Spotify".into(),
        track_id: "spotify:track:midnight-city".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up, We're Dreaming".into(),
        duration_secs: 243.0,
        position_secs,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_rate: 1.0,
        playback_state: state,
        shuffle: false,
        repeat: RepeatMode::Off,
        artwork_key: None,
    }
}

fn play(clock: &mut PlaybackClock, position_secs: f64, now: f64) {
    clock.observe(
        PlaybackObservation {
            identity: "spotify:track:midnight-city",
            position_secs,
            duration_secs: 243.0,
            playback_state: PlaybackState::Playing,
            rate: 1.0,
        },
        now,
    );
}

#[test]
fn elapsed_tracks_real_playback_within_a_quarter_second() {
    let mut clock = PlaybackClock::new();
    play(&mut clock, 9.0, 100.0);
    let media = track(PlaybackState::Playing, 9.0);

    // The scenario from the ticket: real playback is 0:36 while the old label showed 0:09.
    let frame = MediaTimeFrame::at(&media, &clock, 127.0);
    assert!(
        (frame.elapsed_secs - 36.0).abs() < 0.25,
        "elapsed must follow the real monotonic clock, got {:.3}",
        frame.elapsed_secs
    );
    assert_eq!(frame.elapsed_text, "0:36");
    assert_eq!(frame.duration_text, "4:03");
    assert!((frame.progress - 36.0 / 243.0).abs() < 1e-6);
    assert!(frame.playing);

    // A sub-second sample stays well inside the ±250 ms acceptance bound.
    let later = MediaTimeFrame::at(&media, &clock, 130.24);
    assert!((later.elapsed_secs - 39.24).abs() < 0.25);
    assert_eq!(later.elapsed_text, "0:39");
}

#[test]
fn one_hz_cadence_lands_whole_second_boundaries_only() {
    // At 9.0 s the next label change is 10.0 s: one full second away plus the guard.
    let due = next_update_due(100.0, 9.0, true, false).expect("playing arms a tick");
    assert!((due - 101.002).abs() < 1e-9);
    assert_eq!(next_label_second(9.0), 10);

    // Joined mid-second, the wake is shortened so the label changes just past :36.0.
    let due = next_update_due(127.62, 36.62, true, false).expect("playing arms a tick");
    assert!(
        (due - (127.62 + 0.38 + 0.002)).abs() < 1e-9,
        "next tick must land just past the whole second, got {due}"
    );
    assert!(due - 127.62 <= NATIVE_MEDIA_TIME_TICK_SECS + 0.01);

    // A tick that lands exactly on a boundary never degenerates into a spin.
    let due = next_update_due(100.0, 36.0, true, false).expect("playing arms a tick");
    assert!(due - 100.0 >= 0.05);
    assert!(due - 100.0 <= 1.01);
}

#[test]
fn paused_stopped_and_hidden_playback_arm_zero_timers() {
    assert_eq!(next_update_due(100.0, 36.0, false, false), None);
    // Scrubbing is the only non-playing state a native layer would ever follow.
    let scrub_due = next_update_due(100.0, 36.0, false, true).expect("scrub cadence");
    assert!((scrub_due - (100.0 + NATIVE_MEDIA_TIME_SCRUB_TICK_SECS)).abs() < 1e-9);
}

#[test]
fn seek_resyncs_the_frame_immediately_and_replans_the_next_tick() {
    let mut clock = PlaybackClock::new();
    play(&mut clock, 9.0, 100.0);
    let media = track(PlaybackState::Playing, 9.0);

    clock.seek(120.0, 110.0);
    let frame = MediaTimeFrame::at(&media, &clock, 110.0);
    assert_eq!(frame.elapsed_text, "2:00");
    assert!((frame.elapsed_secs - 120.0).abs() < 1e-9);
    assert!((frame.progress - 120.0 / 243.0).abs() < 1e-6);

    // Whole-second scheduling from the new anchor: next label just past 2:01.
    let due = next_update_due(110.0, frame.elapsed_secs, frame.playing, false)
        .expect("playing seeks arm the next tick");
    assert!((due - 111.002).abs() < 1e-9);

    // A seek past the end clamps through the clock, never showing an impossible time.
    clock.seek(900.0, 111.0);
    let clamped = MediaTimeFrame::at(&media, &clock, 111.0);
    assert!((clamped.elapsed_secs - 243.0).abs() < 1e-9);
    assert_eq!(clamped.elapsed_text, "4:03");
    assert_eq!(clamped.progress, 1.0);
}

#[test]
fn pause_freezes_the_label_and_resume_replans_from_the_frozen_second() {
    let mut clock = PlaybackClock::new();
    play(&mut clock, 9.0, 100.0);
    let media = track(PlaybackState::Playing, 9.0);
    clock.pause(109.5);
    let paused = MediaTimeFrame::at(&media, &clock, 200.0);
    assert_eq!(paused.elapsed_text, "0:18");
    assert!((paused.elapsed_secs - 18.5).abs() < 1e-9);
    // `MediaTimeFrame::at` still reads the clock; the track's state is what stops compare.
    clock.play(200.0);
    let resumed = MediaTimeFrame::at(&media, &clock, 200.0);
    assert!((resumed.elapsed_secs - 18.5).abs() < 1e-9);
}

#[test]
fn metadata_only_track_with_an_inactive_clock_uses_the_track_estimate_not_zero() {
    let clock = PlaybackClock::new();
    let mut media = track(PlaybackState::Playing, 12.0);
    media.position_timestamp_secs = 50.0;
    let frame = MediaTimeFrame::at(&media, &clock, 53.0);
    assert!(
        (frame.elapsed_secs - media.estimated_position_at(53.0)).abs() < 1e-9,
        "an inactive clock must not fabricate 0:00"
    );
    assert_eq!(frame.elapsed_text, "0:15");
}

#[test]
fn geometry_splits_labels_and_seek_track_from_the_laid_out_row() {
    // The expanded card's scrubber row: 277 pt card - 24 px - 26*2 labels - 12 gaps = 253 pt.
    let row = Rect::new(180.0, 120.0, 253.0, 14.0);
    let geometry = MediaTimeGeometry::from_scrubber_row(row, 188.0, 26.0, 3.0);

    assert_eq!(geometry.scrubber, row);
    assert_eq!(geometry.elapsed, Rect::new(180.0, 120.0, 26.0, 14.0));
    assert_eq!(geometry.duration, Rect::new(407.0, 120.0, 26.0, 14.0));
    // Two equal 6.5 pt gaps around the 188 pt track.
    assert_eq!(geometry.track, Rect::new(212.5, 125.5, 188.0, 3.0));

    // A row narrower than the fixed pieces degrades without negative boxes.
    let tight =
        MediaTimeGeometry::from_scrubber_row(Rect::new(0.0, 0.0, 100.0, 14.0), 188.0, 26.0, 3.0);
    assert!(tight.track.width >= 0.0);
    assert_eq!(tight.elapsed.width, 26.0);
    assert_eq!(tight.duration.x, 74.0);
}

#[test]
fn style_defaults_are_plain_theme_data_not_a_glance_ui_import() {
    let style = MediaTimeStyle::default();
    assert_eq!(style.font_family, "System Font");
    assert_eq!(style.font_size, 9.5);
    assert_eq!(style.font_weight, 500.0);
    assert!(style.fill_color.a > 0.5);
    assert!(style.track_height > 0.0);
    assert!(style.thumb_size > 0.0);
}
