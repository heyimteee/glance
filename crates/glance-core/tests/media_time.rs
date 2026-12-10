//! Native elapsed/seek layer contract: frame truth, clamp/seek resync, cadence and geometry.
//!
//! These are pure tests: no AppKit, no timer and no GPU. They prove the values the native
//! layer renders and exactly when the UI arms its next 1 Hz wake.

use glance_core::display::Rect;
use glance_core::media::{
    MediaProvider, MediaTrack, PlaybackClock, PlaybackContent, PlaybackObservation,
    PlaybackObservationAge, PlaybackState, RepeatMode,
};
use glance_core::media_time::{
    COMPACT_SYNTH_BARS, COMPACT_SYNTH_KEYFRAMES, CompactMediaGeometry, CompactMediaTimeStyle,
    CompactSynth, MediaTimeFrame, MediaTimeGeometry, MediaTimeStyle, MediaTimeUpdate,
    NATIVE_MEDIA_TIME_MIN_DELAY_SECS, NATIVE_MEDIA_TIME_SCRUB_TICK_SECS,
    NATIVE_MEDIA_TIME_TICK_SECS, TRACK_END_SETTLE_SECS, TrackEndProbeGuard,
    UNKNOWN_MEDIA_TIME_TEXT, clamp_elapsed_to_duration, clamp_playback_rate,
    compact_first_colon_cell, next_compact_tick, next_label_second, next_update_due,
};
use glance_core::presentation::ShellCrossfade;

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
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
}

fn play(clock: &mut PlaybackClock, position_secs: f64, now: f64) {
    play_at_rate(clock, position_secs, now, 1.0);
}

fn play_at_rate(clock: &mut PlaybackClock, position_secs: f64, now: f64, rate: f64) {
    clock.observe(
        PlaybackObservation {
            content: PlaybackContent::new(
                "Midnight City",
                "M83",
                "Hurry Up, We're Dreaming",
                243.0,
            ),
            position_secs: Some(position_secs),
            duration_secs: 243.0,
            playback_state: PlaybackState::Playing,
            rate,
            age: PlaybackObservationAge::Receipt,
        },
        now,
    );
}

fn rate_track(state: PlaybackState, position_secs: f64, rate: f64) -> MediaTrack {
    MediaTrack {
        playback_rate: rate,
        ..track(state, position_secs)
    }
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
fn an_unknown_live_duration_is_never_a_fabricated_zero() {
    // Twitch/podcast/browser live items publish no duration. The expanded seek row must read
    // the unknown marker, not a fabricated `0:00`.
    let live = MediaTrack {
        duration_secs: 0.0,
        ..track(PlaybackState::Playing, 12.0)
    };
    let frame = MediaTimeFrame::at(&live, &PlaybackClock::new(), 0.0);
    assert_eq!(frame.elapsed_text, "0:12");
    assert_eq!(
        frame.duration_text,
        glance_core::media_time::UNKNOWN_MEDIA_TIME_TEXT
    );
    assert!(!frame.duration_known);
    assert!((frame.progress - 0.0).abs() < 1e-9);

    // A negative/garbage duration is unknown too, never a zero-length track.
    let negative = MediaTrack {
        duration_secs: -5.0,
        ..track(PlaybackState::Playing, 12.0)
    };
    let frame = MediaTimeFrame::at(&negative, &PlaybackClock::new(), 0.0);
    assert_eq!(
        frame.duration_text,
        glance_core::media_time::UNKNOWN_MEDIA_TIME_TEXT
    );
}

#[test]
fn one_hz_cadence_lands_whole_second_boundaries_only() {
    // At 9.0 s the next label change is 10.0 s: one full second away plus the guard.
    let due = next_update_due(100.0, 9.0, true, false, 1.0).expect("playing arms a tick");
    assert!((due - 101.002).abs() < 1e-9);
    assert_eq!(next_label_second(9.0), 10);

    // Joined mid-second, the wake is shortened so the label changes just past :36.0.
    let due = next_update_due(127.62, 36.62, true, false, 1.0).expect("playing arms a tick");
    assert!(
        (due - (127.62 + 0.38 + 0.002)).abs() < 1e-9,
        "next tick must land just past the whole second, got {due}"
    );
    assert!(due - 127.62 <= NATIVE_MEDIA_TIME_TICK_SECS + 0.01);

    // A tick that lands exactly on a boundary never degenerates into a spin.
    let due = next_update_due(100.0, 36.0, true, false, 1.0).expect("playing arms a tick");
    assert!(due - 100.0 >= 0.05);
    assert!(due - 100.0 <= 1.01);
}

// REG-122: see docs/regressions.md
#[test]
fn double_speed_arms_half_second_ticks_and_never_skips_a_media_second() {
    let mut clock = PlaybackClock::new();
    play_at_rate(&mut clock, 0.0, 100.0, 2.0);
    let media = rate_track(PlaybackState::Playing, 0.0, 2.0);

    // From 0:00 at exactly a whole second, 2x must arm ~0.5 s, not 1 s.
    let mut now = 100.0;
    let mut labels = Vec::new();
    for _ in 0..3 {
        let frame = MediaTimeFrame::at(&media, &clock, now);
        labels.push(frame.elapsed_text.clone());
        let due = next_update_due(now, frame.elapsed_secs, frame.playing, false, 2.0)
            .expect("2x playing arms a tick");
        let wall = due - now;
        assert!(
            (0.49..=0.51).contains(&wall),
            "2x whole second must arm ~0.5 s, got {wall:.6}s"
        );
        if labels.len() == 1 {
            assert!(
                (wall - 0.502).abs() < 1e-6,
                "2x from an exact boundary must arm half a second plus the guard, got {wall:.6}s"
            );
        }
        assert!(
            wall >= NATIVE_MEDIA_TIME_MIN_DELAY_SECS,
            "2x cadence must never collapse into a zero-length spin"
        );
        now = due;
    }
    assert_eq!(
        labels,
        ["0:00", "0:01", "0:02"],
        "a 2x label must show every second instead of skipping 0:01"
    );
}

// REG-122: see docs/regressions.md
#[test]
fn half_speed_arms_two_second_ticks_without_double_waking_a_second() {
    let mut clock = PlaybackClock::new();
    play_at_rate(&mut clock, 9.0, 100.0, 0.5);
    let media = rate_track(PlaybackState::Playing, 9.0, 0.5);

    let due = next_update_due(100.0, 9.0, true, false, 0.5).expect("0.5x playing arms a tick");
    assert!(
        (due - 102.002).abs() < 1e-9,
        "0.5x must arm a two-second wall delay, got {:.3}",
        due - 100.0
    );

    // A 1 Hz wake halfway through would re-send the unchanged 0:09 and double-wake.
    let midpoint = MediaTimeFrame::at(&media, &clock, 101.002);
    assert_eq!(midpoint.elapsed_text, "0:09");
    assert_eq!(next_label_second(midpoint.elapsed_secs), 10);
    assert!(
        due - 101.002 > 0.9,
        "the armed wake must stay past the unchanged second"
    );

    // At the scheduled boundary the label changes once, then waits another ~2 s.
    let at_due = MediaTimeFrame::at(&media, &clock, due);
    assert_eq!(at_due.elapsed_text, "0:10");
    let next = next_update_due(due, at_due.elapsed_secs, true, false, 0.5)
        .expect("0.5x keeps arming after the boundary");
    assert!(
        (next - due - 2.0).abs() < 1e-6,
        "0.5x must not wake again for the same media second, got {:.3}",
        next - due
    );
    let at_next = MediaTimeFrame::at(&media, &clock, next);
    assert_eq!(at_next.elapsed_text, "0:11");
}

#[test]
fn normal_speed_and_missing_rates_keep_the_one_hz_cadence() {
    let baseline = next_update_due(100.0, 9.0, true, false, 1.0);
    assert_eq!(baseline, Some(101.002));
    assert_eq!(
        next_update_due(100.0, 9.0, true, false, f64::NAN),
        baseline,
        "a non-finite rate must fall back to 1x, not arm no tick"
    );
    assert_eq!(
        next_update_due(100.0, 9.0, true, false, 0.0),
        baseline,
        "a paused/unknown rate must fall back to the normal cadence"
    );
    assert_eq!(next_update_due(100.0, 9.0, true, false, -2.0), baseline);
}

#[test]
fn playback_rate_is_clamped_and_never_arms_a_zero_length_spin() {
    assert_eq!(clamp_playback_rate(0.0), 1.0);
    assert_eq!(clamp_playback_rate(-2.0), 1.0);
    assert_eq!(clamp_playback_rate(f64::NAN), 1.0);
    assert_eq!(clamp_playback_rate(f64::INFINITY), 1.0);
    assert_eq!(clamp_playback_rate(0.01), 0.1);
    assert_eq!(clamp_playback_rate(16.0), 8.0);
    assert_eq!(clamp_playback_rate(1.25), 1.25);

    // Above the ceiling the cadence stays at most 8 label updates per wall second.
    let fast = next_update_due(100.0, 9.0, true, false, 16.0).expect("clamped fast tick");
    assert!((fast - 100.125 - 0.002).abs() < 1e-9);

    // Below the floor it waits at most ten wall seconds for the next label.
    let slow = next_update_due(100.0, 9.0, true, false, 0.01).expect("clamped slow tick");
    assert!((slow - 110.002).abs() < 1e-9);

    // Fractional second at the fastest rate still yields a real wake, never a zero spin.
    let spin = next_update_due(100.0, 35.999_999, true, false, 1_000.0)
        .expect("a boundary tick is still a real wake");
    assert!(
        (spin - 100.0 - NATIVE_MEDIA_TIME_MIN_DELAY_SECS).abs() < 1e-12,
        "boundary ticks must be floored to the minimum delay, got {:.9}",
        spin - 100.0
    );
}

#[test]
fn paused_stopped_and_hidden_playback_arm_zero_timers() {
    assert_eq!(next_update_due(100.0, 36.0, false, false, 1.0), None);
    // A playback rate never resurrects a paused timer, whatever the provider reports.
    assert_eq!(next_update_due(100.0, 36.0, false, false, 2.0), None);
    assert_eq!(next_update_due(100.0, 36.0, false, false, 0.5), None);
    // Scrubbing is the only non-playing state a native layer would ever follow.
    let scrub_due = next_update_due(100.0, 36.0, false, true, 1.0).expect("scrub cadence");
    assert!((scrub_due - (100.0 + NATIVE_MEDIA_TIME_SCRUB_TICK_SECS)).abs() < 1e-9);
    // The scrub tick is wall-clock based and independent of the playback rate.
    assert_eq!(
        next_update_due(100.0, 36.0, false, true, 2.0),
        Some(scrub_due)
    );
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
    let due = next_update_due(110.0, frame.elapsed_secs, frame.playing, false, 1.0)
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
    assert!(frame.elapsed_known);
}

#[test]
fn compact_synth_keyframe_times_span_the_loop_evenly() {
    // Core Animation needs one key time per chord value, evenly spanning 0..=1 so the loop's
    // rhythm is exactly the 5-keyframe shape the pure synth produced. A second hand-written
    // list in the native view can drift from `COMPACT_SYNTH_KEYFRAMES`; this is the one source.
    let times = glance_core::media_time::compact_synth_key_times();
    assert_eq!(times, [0.0, 0.25, 0.5, 0.75, 1.0]);
    assert!(
        times.windows(2).all(|pair| pair[1] > pair[0]),
        "key times must be strictly increasing"
    );
}

// REG-006: see docs/regressions.md
#[test]
fn an_unknown_position_without_a_clock_anchor_renders_an_unknown_elapsed_state() {
    // A metadata-only snapshot has no trustworthy origin. Showing 0:00 would be a fabricated
    // playback position, so every native seam must render "–:––" with an empty seek fill
    // while the duration the provider did report stays visible.
    let clock = PlaybackClock::new();
    let mut media = track(PlaybackState::Playing, 0.0);
    media.position_known = false;
    let frame = MediaTimeFrame::at(&media, &clock, 100.0);
    assert!(!frame.elapsed_known);
    assert_eq!(frame.elapsed_text, "–:––");
    assert_eq!(frame.elapsed_secs, 0.0);
    assert_eq!(frame.progress, 0.0, "an unknown position has no fill");
    assert_eq!(frame.duration_text, "4:03");
    assert!((frame.duration_secs - 243.0).abs() < 1e-9);
}

#[test]
fn an_active_clock_that_has_not_anchored_a_position_is_still_unknown() {
    // The clock can know the new song and play state while its first measurement is still
    // missing (a metadata-only MediaRemote update). That anchor is not a real 0:00 either.
    let mut clock = PlaybackClock::new();
    clock.observe(
        PlaybackObservation {
            content: PlaybackContent::new(
                "Midnight City",
                "M83",
                "Hurry Up, We're Dreaming",
                243.0,
            ),
            position_secs: None,
            duration_secs: 243.0,
            playback_state: PlaybackState::Playing,
            rate: 1.0,
            age: PlaybackObservationAge::Receipt,
        },
        100.0,
    );
    let media = track(PlaybackState::Playing, 0.0);
    let frame = MediaTimeFrame::at(&media, &clock, 105.0);
    assert!(!frame.elapsed_known);
    assert_eq!(frame.elapsed_text, "–:––");
    assert_eq!(frame.progress, 0.0);
    assert_eq!(frame.duration_text, "4:03");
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

#[test]
fn compact_geometry_spans_the_bars_and_the_whole_time_run() {
    // Compact pill after #53: 448 pt core centred in the 680 pt canvas, 202 pt housing.
    // The left wing starts 12 pt inside the core; the time run ends 12 pt before the housing.
    let spectrum = Rect::new(128.0, 12.5, 11.5, 13.0);
    let time = glance_core::media_time::compact_time_row_layout(
        227.0,
        13.06,
        11.88,
        "0:28",
        Some("4:09"),
        249.0,
        75.5,
    );
    let elapsed = time.elapsed;
    let slash = time.slash.expect("slash box");
    let duration = time.duration.expect("duration box");

    let geometry = CompactMediaGeometry::from_pill_parts(spectrum, time);
    assert_eq!(geometry.spectrum, spectrum);
    assert_eq!(geometry.elapsed, elapsed);
    assert_eq!(geometry.slash, Some(slash));
    assert_eq!(geometry.duration, Some(duration));
    assert_eq!(geometry.time, time.cluster);

    let frame = geometry.native_frame();
    assert!((frame.x - spectrum.x).abs() < 1e-6);
    assert_eq!(frame.y, spectrum.y);
    assert!((frame.x + frame.width - (duration.x + duration.width)).abs() < 1e-6);
    assert!((frame.y + frame.height - (spectrum.y + spectrum.height)).abs() < 1e-6);

    // A duration-less track (radio/stream) spans only the bars and the elapsed box.
    let unknown_time = glance_core::media_time::compact_time_row_layout(
        227.0,
        13.06,
        11.88,
        UNKNOWN_MEDIA_TIME_TEXT,
        None,
        0.0,
        75.5,
    );
    let unknown = CompactMediaGeometry::from_pill_parts(spectrum, unknown_time);
    let frame = unknown.native_frame();
    assert!((frame.x + frame.width - (unknown.elapsed.x + unknown.elapsed.width)).abs() < 1e-6);
    assert_eq!(frame.y, spectrum.y);
    assert_eq!(unknown.duration, None);
    assert_eq!(unknown.slash, None);

    // Degenerate rects never produce a negative native frame.
    let empty_time =
        glance_core::media_time::compact_time_row_layout(0.0, 0.0, 0.0, "", None, 0.0, 0.0);
    let empty = CompactMediaGeometry::from_pill_parts(Rect::new(0.0, 0.0, 0.0, 0.0), empty_time);
    let frame = empty.native_frame();
    assert!(frame.width >= 0.0);
    assert!(frame.height >= 0.0);
}

// REG-001: see docs/regressions.md
#[test]
fn compact_synth_rhythm_is_seeded_by_the_track_and_stops_when_paused() {
    let playing = CompactSynth::for_track("am-42", true, false);
    assert!(playing.playing);
    assert!(playing.animate);
    assert_eq!(playing.heights.len(), COMPACT_SYNTH_BARS);
    assert_eq!(playing.bars.len(), COMPACT_SYNTH_BARS);
    for (bar, height) in playing.bars.iter().zip(playing.heights) {
        assert_eq!(bar.values.len(), COMPACT_SYNTH_KEYFRAMES);
        assert!(
            (1.0..=2.2).contains(&bar.duration_secs),
            "a bar loop must run for a human-visible 1–2.2 s, got {}",
            bar.duration_secs
        );
        let scale = height / 13.0;
        assert!(
            bar.values.iter().all(|v| (0.15..=1.0).contains(v)),
            "keyframe scales stay inside the bar: {bar:?}"
        );
        assert!(
            bar.values.iter().any(|v| (*v - scale).abs() > 0.05),
            "the loop must actually move around the seeded equilibrium: {bar:?}"
        );
        assert_eq!(
            bar.values[0],
            bar.values[COMPACT_SYNTH_KEYFRAMES - 1],
            "the repeating loop must close without a snap: {bar:?}"
        );
    }

    // The same track always gets the same rhythm; another track gets another one.
    assert_eq!(playing, CompactSynth::for_track("am-42", true, false));
    let other = CompactSynth::for_track("am-99", true, false);
    assert_ne!(playing.seed, other.seed);
    assert_ne!(playing.bars, other.bars);

    // Paused playback rests on the compact paused heights, with no animation.
    let paused = CompactSynth::for_track("am-42", false, false);
    assert!(!paused.playing);
    assert!(!paused.animate);
    assert_eq!(paused.heights, [3.8, 5.2, 3.4]);

    // Reduce Motion keeps the playing chord but never animates it.
    let reduced = CompactSynth::for_track("am-42", true, true);
    assert!(reduced.playing);
    assert!(!reduced.animate);
    assert_eq!(reduced.heights, playing.heights);
    assert!(reduced.bars.iter().all(|bar| bar.duration_secs > 0.0));
}

#[test]
fn compact_style_defaults_match_the_rune_left_wing() {
    let style = CompactMediaTimeStyle::default();
    assert_eq!(style.font_family, "System Font");
    assert_eq!(style.font_size, 9.0);
    assert_eq!(style.font_weight, 500.0);
    assert_eq!(style.bar_width, 2.5);
    assert_eq!(style.bar_stride, 4.5);
    assert_eq!(style.bar_height, 13.0);
    assert_eq!(style.bar_corner_radius, 1.25);
    assert!(style.elapsed_color.a >= style.duration_color.a);
}

// REG-009: see docs/regressions.md
#[test]
fn compact_tick_targets_the_next_displayed_second_across_rates_seeks_and_rollovers() {
    let one = |elapsed: f64| next_compact_tick(elapsed, 0.0, true, true, 1.0).expect("1x tick");
    // Mid-second and a seek within the same second both target the same boundary.
    assert!((one(10.10) - 0.902).abs() < 1e-9);
    assert!((one(10.90) - 0.102).abs() < 1e-9);
    assert!(one(10.999_999) >= NATIVE_MEDIA_TIME_MIN_DELAY_SECS);

    // 2x and 0.5x divide the wall delay, never skip or double a media second.
    let fast = next_compact_tick(10.0, 0.0, true, true, 2.0).expect("2x tick");
    assert!((fast - 0.502).abs() < 1e-9);
    let slow = next_compact_tick(10.0, 0.0, true, true, 0.5).expect("0.5x tick");
    assert!((slow - 2.002).abs() < 1e-9);

    // Whole-minute and whole-hour rollovers format the next second, not the previous one.
    assert_eq!(next_label_second(59.0), 60);
    assert!((one(59.6) - 0.402).abs() < 1e-9);
    assert_eq!(next_label_second(3599.0), 3600);
    assert!((one(3599.6) - 0.402).abs() < 1e-9);
}

#[test]
fn compact_tick_is_absent_for_paused_or_unknown_elapsed() {
    assert_eq!(next_compact_tick(10.0, 0.0, true, false, 1.0), None);
    assert_eq!(next_compact_tick(10.0, 0.0, false, true, 1.0), None);
    assert_eq!(next_compact_tick(f64::NAN, 0.0, true, true, 1.0), None);
}

// REG-T183-1: see docs/regressions.md
#[test]
fn compact_elapsed_never_exceeds_a_known_duration() {
    // The reported #183 shape: a 3:22 track whose position runs past its end
    // while no newer track sample has arrived. The live clock may carry no
    // duration of its own, so the frame (which takes the duration from the
    // track) must clamp itself, never render `3:53 / 3:22`.
    let mut clock = PlaybackClock::new();
    clock.observe(
        PlaybackObservation {
            content: PlaybackContent::new("Midnight City", "M83", "", 0.0),
            position_secs: Some(190.0),
            duration_secs: 0.0,
            playback_state: PlaybackState::Playing,
            rate: 1.0,
            age: PlaybackObservationAge::Receipt,
        },
        100.0,
    );
    let overrun = MediaTrack {
        duration_secs: 202.0,
        ..track(PlaybackState::Playing, 190.0)
    };
    let frame = MediaTimeFrame::at(&overrun, &clock, 143.0);
    assert_eq!(frame.elapsed_secs, 202.0);
    assert_eq!(frame.elapsed_text, "3:22");
    assert_eq!(frame.duration_text, "3:22");
    assert_eq!(frame.progress, 1.0);
    // The clamp helper itself: known durations bound, unknown ones pass through.
    assert_eq!(clamp_elapsed_to_duration(233.0, 202.0), 202.0);
    assert_eq!(clamp_elapsed_to_duration(233.0, 0.0), 233.0);
    assert_eq!(clamp_elapsed_to_duration(-1.0, 202.0), 0.0);
    assert_eq!(clamp_elapsed_to_duration(f64::NAN, 202.0), 0.0);
}

// REG-T183-1: see docs/regressions.md
#[test]
fn compact_tick_stops_at_a_known_duration_but_live_streams_keep_ticking() {
    // At and past the end of a known-duration track there is no next tick:
    // zero wasted wakes past track end (#183).
    assert_eq!(next_compact_tick(202.0, 202.0, true, true, 1.0), None);
    assert_eq!(next_compact_tick(233.0, 202.0, true, true, 1.0), None);
    assert_eq!(next_compact_tick(202.0, 202.0, true, false, 1.0), None);

    // The wake before the end lands on the end boundary, not a second past it.
    let to_end = next_compact_tick(201.6, 202.0, true, true, 1.0).expect("tick to end");
    assert!((to_end - 0.402).abs() < 1e-9, "got {to_end}");
    // A fractional duration ends before the next whole second; the tick is
    // capped at the remaining wall time instead of overshooting the track.
    let fractional = next_compact_tick(202.1, 202.5, true, true, 1.0).expect("fractional end");
    assert!((fractional - 0.402).abs() < 1e-9, "got {fractional}");
    // Rate divides the remaining wall time the same way it divides a second.
    let fast = next_compact_tick(201.6, 202.0, true, true, 2.0).expect("2x to end");
    assert!((fast - 0.202).abs() < 1e-9, "got {fast}");

    // Live streams (unknown duration) tick forever, past any elapsed value.
    assert!(next_compact_tick(202.0, 0.0, true, true, 1.0).is_some());
    assert!(next_compact_tick(233.0, 0.0, true, true, 1.0).is_some());
    assert!(next_compact_tick(233.0, -5.0, true, true, 1.0).is_some());
    assert!(next_compact_tick(233.0, f64::NAN, true, true, 1.0).is_some());
}

// REG-T183-1: see docs/regressions.md
#[test]
fn track_end_probe_fires_once_per_track_and_never_loops() {
    let mut guard = TrackEndProbeGuard::new();
    // Below the end: no probe.
    assert!(!guard.observe(7, 201.9, 202.0, true, true));
    // At the end: exactly one probe.
    assert!(guard.observe(7, 202.0, 202.0, true, true));
    // The same track stuck at/past the end never re-fires (no polling loop).
    for _ in 0..10 {
        assert!(!guard.observe(7, 202.0, 202.0, true, true));
        assert!(!guard.observe(7, 250.0, 202.0, true, true));
    }
    // A different track (new seed) reaching its own end fires again.
    assert!(guard.observe(8, 180.0, 180.0, true, true));
    assert!(!guard.observe(8, 180.0, 180.0, true, true));
    // The same seed at a different duration is a different end.
    assert!(guard.observe(8, 200.0, 200.0, true, true));
    // Seeking back below the end re-arms that track's single probe.
    assert!(!guard.observe(8, 10.0, 200.0, true, true));
    assert!(guard.observe(8, 200.0, 200.0, true, true));
    // The settle delay the native layer waits before probing is bounded.
    assert!((0.5..=1.0).contains(&TRACK_END_SETTLE_SECS));
}

// REG-T183-1: see docs/regressions.md
#[test]
fn track_end_probe_never_fires_paused_unknown_or_live() {
    let mut guard = TrackEndProbeGuard::new();
    // Paused at the end does not fire and does not consume the one shot.
    assert!(!guard.observe(9, 202.0, 202.0, true, false));
    assert!(guard.observe(9, 202.0, 202.0, true, true));
    // Unknown duration (live) and unknown elapsed never fire.
    assert!(!guard.observe(10, 999.0, 0.0, true, true));
    assert!(!guard.observe(10, 999.0, -1.0, true, true));
    assert!(!guard.observe(10, 999.0, f64::NAN, true, true));
    assert!(!guard.observe(10, 202.0, 202.0, false, true));
    assert!(!guard.observe(10, f64::NAN, 202.0, true, true));
    // A fractional end fires only once actually reached.
    assert!(!guard.observe(11, 202.4, 202.5, true, true));
    assert!(guard.observe(11, 202.5, 202.5, true, true));
}

#[test]
fn compact_first_colon_cell_right_aligns_the_elapsed_run() {
    // Tabular advances at 9 pt: digit 0.664 em, colon 0.334 em. "0:28" is 2.326 em wide, so
    // right-aligned in a 40 pt box at x=100 its colon cell starts after the first digit:
    // 100 + 40 - 20.934 + 5.976.
    let cell =
        compact_first_colon_cell("0:28", 9.0, 100.0, 40.0, true).expect("elapsed text has a colon");
    assert!((cell.0 - 125.042).abs() < 0.01, "colon start {}", cell.0);
    assert!((cell.1 - 128.048).abs() < 0.01, "colon end {}", cell.1);
}

#[test]
fn compact_first_colon_cell_left_aligns_the_duration_run() {
    // The live duration layer is left-aligned, so "4:09" starts at its frame x and the colon
    // cell follows the first digit: 200 + 5.976 .. 200 + 8.982.
    let cell = compact_first_colon_cell("4:09", 9.0, 200.0, 30.0, false)
        .expect("duration text has a colon");
    assert!((cell.0 - 205.976).abs() < 0.01, "colon start {}", cell.0);
    assert!((cell.1 - 208.982).abs() < 0.01, "colon end {}", cell.1);
}

#[test]
fn compact_first_colon_cell_uses_the_first_colon_of_an_hour_long_label() {
    // "1:00:09": the first colon still follows exactly one digit.
    let cell = compact_first_colon_cell("1:00:09", 9.0, 200.0, 60.0, false)
        .expect("hour-long text has a colon");
    assert!((cell.0 - 205.976).abs() < 0.01, "colon start {}", cell.0);
    assert!((cell.1 - 208.982).abs() < 0.01, "colon end {}", cell.1);
}

#[test]
fn compact_first_colon_cell_is_none_without_a_colon_or_font() {
    assert!(compact_first_colon_cell("28", 9.0, 0.0, 40.0, true).is_none());
    assert!(compact_first_colon_cell("0:28", 0.0, 0.0, 40.0, true).is_none());
    assert!(compact_first_colon_cell("0:28", f32::NAN, 0.0, 40.0, true).is_none());
}

// REG-T185-1: see docs/regressions.md
#[test]
fn native_compact_fade_steps_are_distinct_updates_carrying_the_crossfade_opacity() {
    // The native timer/synth view must fade in sync with the Rune compact wings during the
    // compact -> expanded open. The UI deduplicates native updates by value, so every fade
    // step (same geometry/frame, new opacity) must compare unequal or the native view would
    // snap from 1 to hidden instead of fading in place.
    let frame = MediaTimeFrame {
        elapsed_secs: 36.0,
        duration_secs: 243.0,
        progress: 36.0 / 243.0,
        elapsed_known: true,
        duration_known: true,
        elapsed_text: "0:36".into(),
        duration_text: "4:03".into(),
        playing: true,
        playback_rate: 1.0,
    };
    let geometry = CompactMediaGeometry::synth_only(Rect::new(128.0, 12.0, 11.5, 13.0));
    let show = |opacity: f32| MediaTimeUpdate::ShowCompact {
        style: CompactMediaTimeStyle::default(),
        geometry,
        frame: frame.clone(),
        synth: CompactSynth::for_track("spotify:track:midnight-city", true, false),
        time_visible: true,
        opacity,
    };

    let mut previous: Option<MediaTimeUpdate> = None;
    for step in 0..=10_u32 {
        let progress = step as f32 / 10.0 * glance_core::presentation::COMPACT_FADE_END_PROGRESS;
        let expected = ShellCrossfade::open(progress, false).compact_opacity;
        let update = show(expected);
        match &update {
            MediaTimeUpdate::ShowCompact {
                opacity,
                geometry: g,
                ..
            } => {
                assert_eq!(
                    *opacity, expected,
                    "progress={progress}: the native update must carry the crossfade opacity"
                );
                assert_eq!(
                    *g, geometry,
                    "progress={progress}: the native fade must not move the compact geometry"
                );
            }
            other => panic!("expected ShowCompact, got {other:?}"),
        }
        if let Some(previous) = &previous {
            assert_ne!(
                &update, previous,
                "progress={progress}: each fade step must be a distinct native update"
            );
        }
        previous = Some(update);
    }
    assert_eq!(
        show(1.0),
        show(1.0),
        "steady-state duplicates still deduplicate"
    );
}
