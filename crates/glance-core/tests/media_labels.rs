//! Seam-2 domain tests for media labels, clock math and visible state (#55, #54).
//!
//! Expected values are the v1.3.0 contract: labels, rate-aware elapsed math, frozen pauses,
//! unknown positions never fabricating `0:00`, and the provider/source fallbacks.

use glance_core::media::{
    ArtworkError, MediaProvider, MediaState, MediaTrack, OklchAccent, PlaybackState, RepeatMode,
    estimate_elapsed_secs, estimate_elapsed_secs_at_rate, format_media_time,
    format_media_time_into, progress_fraction,
};
use glance_core::media_time::{
    compact_time_available_label_width, compact_time_font_and_width, media_time_label_width,
    media_time_text_width,
};

fn track(state: PlaybackState) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: None,
        source_label: String::new(),
        track_id: "t1".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up".into(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: state,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
}

#[test]
fn provider_names_bundles_and_repeat_cycle_match_macos_labels() {
    assert_eq!(
        MediaProvider::AppleMusic.bundle_id(),
        Some("com.apple.Music")
    );
    assert_eq!(
        MediaProvider::Spotify.bundle_id(),
        Some("com.spotify.client")
    );
    assert_eq!(MediaProvider::MediaRemote.bundle_id(), None);
    assert_eq!(MediaProvider::AppleMusic.display_name(), "Apple Music");
    assert_eq!(MediaProvider::Spotify.display_name(), "Spotify");
    assert_eq!(MediaProvider::MediaRemote.display_name(), "Now Playing");

    assert_eq!(RepeatMode::Off.next(), RepeatMode::All);
    assert_eq!(RepeatMode::All.next(), RepeatMode::One);
    assert_eq!(RepeatMode::One.next(), RepeatMode::Off);
}

#[test]
fn oklch_accent_is_clamped_linear_srgb_with_a_readable_neutral() {
    let neutral = OklchAccent::DEFAULT_NEUTRAL.to_linear_rgb();
    assert!(
        neutral.iter().all(|channel| (0.2..=0.8).contains(channel)),
        "{neutral:?}"
    );
    let black = OklchAccent::new(0.0, 0.0, 0.0).to_linear_rgb();
    assert!(black.iter().all(|channel| (0.0..=1.0).contains(channel)));
    let clipped = OklchAccent::new(1.0, 1.0, 300.0).to_linear_rgb();
    assert!(clipped.iter().all(|channel| (0.0..=1.0).contains(channel)));
    assert_eq!(OklchAccent::default(), OklchAccent::DEFAULT_NEUTRAL);
}

// REG-006: see docs/regressions.md
#[test]
fn elapsed_math_freezes_paused_tracks_and_never_fabricates_a_position() {
    assert_eq!(
        estimate_elapsed_secs(45.0, 1_000.0, 243.0, PlaybackState::Playing, 1_010.0),
        55.0
    );
    assert_eq!(
        estimate_elapsed_secs(45.0, 1_000.0, 243.0, PlaybackState::Paused, 1_010.0),
        45.0
    );
    assert_eq!(
        estimate_elapsed_secs(45.0, 1_000.0, 243.0, PlaybackState::Stopped, 1_010.0),
        0.0
    );
    assert_eq!(
        estimate_elapsed_secs(45.0, 1_000.0, 243.0, PlaybackState::Playing, 900.0),
        45.0,
        "negative clock jitter never rewinds"
    );
    assert_eq!(
        estimate_elapsed_secs(240.0, 1_000.0, 243.0, PlaybackState::Playing, 1_010.0),
        243.0,
        "clamped to duration"
    );
    assert_eq!(
        estimate_elapsed_secs(45.0, 1_000.0, 243.0, PlaybackState::Playing, f64::NAN),
        45.0
    );
    assert_eq!(
        estimate_elapsed_secs(f64::NAN, 1_000.0, 243.0, PlaybackState::Playing, 1_010.0),
        0.0
    );
    assert_eq!(
        estimate_elapsed_secs_at_rate(45.0, 1_000.0, 243.0, PlaybackState::Playing, 2.0, 1_010.0),
        65.0
    );
    assert_eq!(
        estimate_elapsed_secs_at_rate(45.0, 1_000.0, 243.0, PlaybackState::Playing, 0.0, 1_010.0),
        55.0,
        "an invalid rate falls back to 1x"
    );
    assert_eq!(
        estimate_elapsed_secs_at_rate(45.0, 1_000.0, 0.0, PlaybackState::Playing, 1.0, 1_010.0),
        55.0,
        "unknown duration does not clamp"
    );
    assert_eq!(progress_fraction(60.0, 240.0), 0.25);
    assert_eq!(progress_fraction(300.0, 240.0), 1.0);
    assert_eq!(progress_fraction(1.0, 0.0), 0.0);
    assert_eq!(progress_fraction(f64::NAN, 240.0), 0.0);
}

#[test]
fn media_time_labels_cover_seconds_minutes_hours_and_unknown_values() {
    assert_eq!(format_media_time(0.0), "0:00");
    assert_eq!(format_media_time(-1.0), "0:00");
    assert_eq!(format_media_time(f64::NAN), "0:00");
    assert_eq!(format_media_time(5.9), "0:05");
    assert_eq!(format_media_time(65.0), "1:05");
    assert_eq!(format_media_time(3_599.0), "59:59");
    assert_eq!(format_media_time(3_600.0), "1:00:00");
    assert_eq!(format_media_time(3_665.0), "1:01:05");
    let mut buffer = String::from("stale");
    format_media_time_into(&mut buffer, 125.0);
    assert_eq!(buffer, "2:05");
    assert!(buffer.capacity() > 0);
}

#[test]
fn track_helpers_resolve_provider_fallbacks_and_advance_on_receipt() {
    let mut playing = track(PlaybackState::Playing);
    assert_eq!(playing.resolved_bundle_id(), Some("com.apple.Music"));
    assert_eq!(playing.resolved_source_label(), "Apple Music");
    playing.source_label = "  Safari  ".into();
    assert_eq!(playing.resolved_source_label(), "Safari");
    playing.source_bundle_id = Some("com.apple.Safari".into());
    assert_eq!(playing.resolved_bundle_id(), Some("com.apple.Safari"));

    playing.receipt_at(1_010.0, 2.0);
    assert_eq!(playing.position_secs, 47.0);
    assert_eq!(playing.position_timestamp_secs, 1_010.0);
    assert_eq!(playing.estimated_position_at(1_020.0), 57.0);
    assert!((playing.progress_at(1_020.0) - 57.0 / 243.0).abs() < 1e-6);

    let mut unknown = track(PlaybackState::Playing);
    unknown.position_known = false;
    unknown.receipt_at(1_010.0, 5.0);
    assert_eq!(
        unknown.position_secs, 45.0,
        "unknown position never anchors"
    );
    assert_eq!(unknown.estimated_position_at(1_020.0), 0.0);

    let mut paused = track(PlaybackState::Paused);
    paused.receipt_at(1_010.0, 5.0);
    assert_eq!(paused.position_secs, 45.0);
    assert_eq!(paused.position_timestamp_secs, 1_010.0);

    let mut invalid = track(PlaybackState::Playing);
    invalid.duration_secs = 0.0;
    invalid.receipt_at(1_010.0, 1_000.0);
    assert_eq!(invalid.position_secs, 1_045.0);
}

#[test]
fn media_state_scene_and_getters_expose_the_selected_session() {
    let mut state = MediaState::new(true);
    assert!(state.universal_media_remote());
    assert!(state.track().is_none());
    assert!(!state.is_playing());
    assert!(!state.is_paused());
    assert!(!state.has_artwork());
    assert!(state.artwork().is_none());
    assert!(state.artwork_fingerprint().is_none());
    assert!(state.fallback_cover().is_none());
    assert_eq!(state.revision(), 0);

    state.set_for_scene(Some(track(PlaybackState::Playing)), None, 1_000.0);
    assert!(state.track().is_some());
    assert!(state.is_playing());
    assert!(!state.is_paused());
    assert!(!state.has_pending_timer());
    assert_eq!(
        state.pause_idle_grace(),
        glance_core::media::DEFAULT_PAUSE_IDLE_GRACE
    );
    state.set_pause_idle_grace(std::time::Duration::from_secs(2));
    assert_eq!(state.pause_idle_grace(), std::time::Duration::from_secs(2));
    let revision = state.revision();
    assert!(revision >= 1);

    state.set_for_scene(Some(track(PlaybackState::Paused)), None, 1_000.0);
    assert!(state.is_paused());
    assert!(!state.is_playing());
    state.set_for_scene(None, None, 1_000.0);
    assert!(state.track().is_none());
    assert!(!state.is_playing());
    assert!(!state.is_paused());
}

#[test]
fn artwork_errors_have_bounded_human_messages() {
    for (error, needle) in [
        (ArtworkError::Empty, "empty"),
        (ArtworkError::TooLarge, "exceeds"),
        (ArtworkError::InvalidDimensions, "dimensions"),
        (ArtworkError::Decode("boom".into()), "boom"),
    ] {
        assert!(error.to_string().contains(needle), "{error}");
    }
}

// REG-010: see docs/regressions.md
#[test]
fn hour_long_labels_size_their_boxes_for_the_longest_format_in_play() {
    // The short-track layout is unchanged: 30 pt still fits `4:03` and `–:––`.
    assert_eq!(media_time_label_width(9.5, 243.0), 30.0);
    assert_eq!(media_time_label_width(9.0, 243.0), 30.0);

    // Real `tnum` measurements from SF Pro medium are 37.64/43.92 pt at 9.5 pt for these
    // strings; the box must be at least that wide plus a safety margin.
    let hour = media_time_label_width(9.5, 5_316.0);
    let ten_hours = media_time_label_width(9.5, 36_000.0);
    assert!(hour >= 37.64 + 1.0, "1:28:36 box {hour}");
    assert!(ten_hours >= 43.92 + 1.0, "10:00:00 box {ten_hours}");
    assert!(ten_hours > hour, "two-digit hours must grow the box");
    assert!(
        media_time_text_width("–:––", 9.5) <= media_time_label_width(9.5, 5_316.0),
        "the unknown-position text must fit too"
    );

    // The compact clock shrinks instead of clipping, and still fits both labels beside the
    // 11.5 pt spectrum column at the reference 14-inch wing width (88 pt).
    let available = compact_time_available_label_width(88.0, 11.5);
    assert!(available >= 34.0, "reference wing available {available}");
    let (font, width) = compact_time_font_and_width(available, 36_000.0);
    assert!((7.0..=9.0).contains(&font), "compact font {font}");
    assert!(
        width <= available + 0.01,
        "compact box {width} > {available}"
    );
    assert!(
        media_time_text_width("10:00:00", font) <= width + 0.01,
        "compact box {width} must fit 10:00:00 at {font} pt"
    );
    let (short_font, short_width) = compact_time_font_and_width(available, 243.0);
    assert_eq!(short_font, 9.0, "short tracks keep the 9 pt compact clock");
    assert_eq!(short_width, 30.0);
}
