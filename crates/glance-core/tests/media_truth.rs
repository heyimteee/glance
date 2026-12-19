//! End-to-end media truth through the notch state machine: one clock, one cover.

use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession};
use glance_core::media::{
    DecodedArtwork, MediaCommand, MediaIdentity, MediaProvider, MediaTrack, PlaybackState,
    RepeatMode, bound_rgba_and_extract_accent,
};
use glance_core::platform::{FakePlatform, PlatformEvent};

fn display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn track(
    title: &str,
    position: f64,
    timestamp: f64,
    state: PlaybackState,
    artwork_key: Option<&str>,
) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::MediaRemote,
        source_bundle_id: Some("net.imput.helium".into()),
        source_label: "Helium".into(),
        track_id: "content-1".into(),
        title: title.into(),
        artist: "M83".into(),
        album: "Hurry Up".into(),
        duration_secs: 240.0,
        position_secs: position,
        position_timestamp_secs: timestamp,
        position_known: true,
        playback_state: state,
        playback_rate: if state == PlaybackState::Playing {
            1.0
        } else {
            0.0
        },
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: artwork_key.map(str::to_string),
    }
}

fn artwork(seed: u8) -> DecodedArtwork {
    let rgba = [seed, seed.wrapping_add(20), seed.wrapping_add(40), 255].repeat(16 * 16);
    bound_rgba_and_extract_accent(&rgba, 16, 16).expect("bounded artwork")
}

fn native_track(title: &str, position: f64, timestamp: f64) -> MediaTrack {
    let mut track = track(title, position, timestamp, PlaybackState::Playing, None);
    track.provider = MediaProvider::AppleMusic;
    track.source_bundle_id = Some("com.apple.Music".into());
    track.source_label = "Apple Music".into();
    track
}

#[test]
fn the_notch_clock_is_the_single_source_of_elapsed_time_through_pause_resume_and_seek() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        10.0,
        100.0,
        PlaybackState::Playing,
        None,
    )));
    assert!((session.machine().media().playback_position_at(100.0) - 10.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(105.0) - 15.0).abs() < 1e-9);
    assert!((session.machine().media().playback_progress_at(105.0) - 15.0 / 240.0).abs() < 1e-6);

    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        16.0,
        106.0,
        PlaybackState::Paused,
        None,
    )));
    assert!((session.machine().media().playback_position_at(500.0) - 16.0).abs() < 1e-9);

    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::PlayPause,
        now_secs: 500.0,
    });
    assert!((session.machine().media().playback_position_at(500.0) - 16.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(502.0) - 18.0).abs() < 1e-9);

    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::Seek {
            position_secs: 90.0,
        },
        now_secs: 510.0,
    });
    assert!((session.machine().media().playback_position_at(510.0) - 90.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(512.0) - 92.0).abs() < 1e-9);
}

// REG-139: see docs/regressions.md
#[test]
fn metadata_only_snapshots_and_artwork_key_churn_never_erase_the_current_cover() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    let cover = artwork(120);
    let fingerprint = cover.fingerprint;
    let first = track(
        "Midnight City",
        10.0,
        100.0,
        PlaybackState::Playing,
        Some("art-1"),
    );
    let owner = MediaIdentity::from_track(&first);
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(first));
    session.dispatch(PlatformEvent::MediaArtworkUpdated {
        owner,
        artwork: cover,
    });
    assert!(session.machine().media().has_artwork());
    assert_eq!(
        session.machine().media().artwork_fingerprint(),
        Some(fingerprint)
    );

    // Same track, different artwork key and no artwork bytes: a metadata-only snapshot.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        20.0,
        110.0,
        PlaybackState::Paused,
        None,
    )));
    assert!(session.machine().media().has_artwork());
    assert_eq!(
        session.machine().media().artwork_fingerprint(),
        Some(fingerprint)
    );

    // A real track change clears the visible cover and switches to a generated fallback.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Outro",
        0.0,
        120.0,
        PlaybackState::Playing,
        None,
    )));
    assert!(!session.machine().media().has_artwork());
    assert_eq!(
        session
            .machine()
            .media()
            .fallback_cover()
            .expect("fallback for a real track")
            .initial
            .as_str(),
        "O"
    );

    // Returning to the previous track promotes the tiny recent cover cache without a decode.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        30.0,
        130.0,
        PlaybackState::Playing,
        Some("art-1"),
    )));
    assert!(session.machine().media().has_artwork());
    assert_eq!(
        session.machine().media().artwork_fingerprint(),
        Some(fingerprint)
    );
}

#[test]
fn deep_dormant_retains_the_current_cover_and_a_real_source_clear_releases_it() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    let cover = artwork(40);
    let fingerprint = cover.fingerprint;
    let first = track(
        "Midnight City",
        10.0,
        100.0,
        PlaybackState::Paused,
        Some("art-1"),
    );
    let owner = MediaIdentity::from_track(&first);
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(first));
    session.dispatch(PlatformEvent::MediaArtworkUpdated {
        owner,
        artwork: cover,
    });
    assert!(session.machine().media().has_artwork());

    // Deep Dormant trims the recent cache but keeps the current 126 KB cover.
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.machine().media().has_artwork());
    assert_eq!(
        session.machine().media().artwork_fingerprint(),
        Some(fingerprint)
    );

    // Reopening still shows the retained cover; only a real source clear releases it.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        10.0,
        200.0,
        PlaybackState::Playing,
        None,
    )));
    assert!(session.machine().media().has_artwork());
    session.dispatch(PlatformEvent::MediaPlaybackCleared);
    assert!(!session.machine().media().has_artwork());
    assert!(session.machine().media().fallback_cover().is_none());
}

#[test]
fn metadata_only_position_updates_do_not_rewind_the_clock_or_clear_the_track() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        30.0,
        100.0,
        PlaybackState::Playing,
        Some("art-1"),
    )));
    let mut metadata_only = track("Midnight City", 0.0, 110.0, PlaybackState::Playing, None);
    metadata_only.position_known = false;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(metadata_only));

    // The real clock keeps advancing; the unknown position did not look like a seek to 0.
    assert!((session.machine().media().playback_position_at(111.0) - 41.0).abs() < 1e-9);
    assert_eq!(
        session
            .machine()
            .media()
            .track()
            .map(|track| track.title.as_str()),
        Some("Midnight City")
    );
}

// REG-002: see docs/regressions.md
#[test]
fn a_failed_native_position_read_never_resets_the_running_clock() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        "Midnight City",
        30.0,
        100.0,
    )));
    assert!((session.machine().media().playback_position_at(110.0) - 40.0).abs() < 1e-9);

    // AppleScript could read the metadata but `player position` failed. The native
    // provider must report position-unknown, not a fabricated 0:00.
    let mut failed = native_track("Midnight City", 0.0, 110.0);
    failed.position_known = false;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(failed));

    assert!((session.machine().media().playback_position_at(110.0) - 40.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(115.0) - 45.0).abs() < 1e-9);
    assert!(
        session.machine().media().clock().position_known(),
        "the failed read must not erase the last real measurement"
    );
}

// REG-002: see docs/regressions.md
#[test]
fn the_same_song_switching_from_native_to_system_keeps_the_running_clock() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        "Midnight City",
        30.0,
        100.0,
    )));
    assert!((session.machine().media().playback_position_at(110.0) - 40.0).abs() < 1e-9);

    // Browser/system media reports the same song (same normalised title/artist/album/
    // duration) without a usable position while the native source still wins arbitration.
    let mut system = track("Midnight City", 0.0, 110.0, PlaybackState::Playing, None);
    system.position_known = false;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system));

    // Apple Music stops reporting; the system source takes over. Same content, so the
    // running clock keeps going instead of anchoring at the system path's missing 0:00.
    session.dispatch(PlatformEvent::MediaSourceCleared {
        provider: MediaProvider::AppleMusic,
    });
    assert_eq!(
        session
            .machine()
            .media()
            .track()
            .map(|track| track.provider),
        Some(MediaProvider::MediaRemote)
    );
    assert!((session.machine().media().playback_position_at(110.0) - 40.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(115.0) - 45.0).abs() < 1e-9);
}

#[test]
fn a_source_that_omits_duration_keeps_the_same_song_clock() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        "Midnight City",
        30.0,
        100.0,
    )));

    // System media often has no duration. A missing duration must not split the same
    // title/artist/album into a new song and reset the clock.
    let mut system = track("Midnight City", 0.0, 110.0, PlaybackState::Playing, None);
    system.position_known = false;
    system.duration_secs = 0.0;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system));
    session.dispatch(PlatformEvent::MediaSourceCleared {
        provider: MediaProvider::AppleMusic,
    });

    assert!((session.machine().media().playback_position_at(110.0) - 40.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(115.0) - 45.0).abs() < 1e-9);
}

#[test]
fn durations_within_two_seconds_keep_the_same_song_clock() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    let mut native = native_track("Midnight City", 30.0, 100.0);
    native.duration_secs = 243.0;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native));

    // Providers round durations differently for the same recording.
    let mut system = track("Midnight City", 0.0, 110.0, PlaybackState::Playing, None);
    system.position_known = false;
    system.duration_secs = 242.6;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system));
    session.dispatch(PlatformEvent::MediaSourceCleared {
        provider: MediaProvider::AppleMusic,
    });

    assert!((session.machine().media().playback_position_at(110.0) - 40.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(115.0) - 45.0).abs() < 1e-9);
}

#[test]
fn the_same_title_and_artist_with_a_different_duration_is_a_new_song() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    let mut native = native_track("Midnight City", 30.0, 100.0);
    native.duration_secs = 180.0;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native));

    // Same title/artist but a 63 s duration difference cannot be the same recording.
    let mut system = track("Midnight City", 10.0, 110.0, PlaybackState::Playing, None);
    system.duration_secs = 243.0;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system));
    session.dispatch(PlatformEvent::MediaSourceCleared {
        provider: MediaProvider::AppleMusic,
    });

    assert!((session.machine().media().playback_position_at(110.0) - 10.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(111.0) - 11.0).abs() < 1e-9);
}

#[test]
fn a_source_that_omits_album_keeps_the_same_song_clock() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        "Midnight City",
        30.0,
        100.0,
    )));

    let mut system = track("Midnight City", 0.0, 110.0, PlaybackState::Playing, None);
    system.position_known = false;
    system.album.clear();
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system));
    session.dispatch(PlatformEvent::MediaSourceCleared {
        provider: MediaProvider::AppleMusic,
    });

    assert!((session.machine().media().playback_position_at(110.0) - 40.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(115.0) - 45.0).abs() < 1e-9);
}

#[test]
fn a_source_with_a_different_album_is_a_new_song() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        "Midnight City",
        30.0,
        100.0,
    )));

    let mut system = track("Midnight City", 10.0, 110.0, PlaybackState::Playing, None);
    system.album = "A Different Album".into();
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system));
    session.dispatch(PlatformEvent::MediaSourceCleared {
        provider: MediaProvider::AppleMusic,
    });

    assert!((session.machine().media().playback_position_at(110.0) - 10.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(111.0) - 11.0).abs() < 1e-9);
}

// REG-002: see docs/regressions.md
#[test]
fn a_new_song_without_a_position_waits_for_its_first_real_measurement() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        90.0,
        100.0,
        PlaybackState::Playing,
        None,
    )));
    assert!((session.machine().media().playback_position_at(120.0) - 110.0).abs() < 1e-9);

    // A new song arrives from a metadata-only notification. Its clock must not inherit
    // the previous song's minute, and it must not claim a 0:00 anchor either.
    let mut next = track("Outro", 0.0, 120.0, PlaybackState::Playing, None);
    next.position_known = false;
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(next));
    assert!(!session.machine().media().clock().position_known());

    // The first real measurement starts the new song's clock.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Outro",
        12.0,
        130.0,
        PlaybackState::Playing,
        None,
    )));
    assert!((session.machine().media().playback_position_at(130.0) - 12.0).abs() < 1e-9);
    assert!((session.machine().media().playback_position_at(132.0) - 14.0).abs() < 1e-9);
}

// REG-125: see docs/regressions.md
#[test]
fn position_only_snapshots_do_not_bump_the_media_revision() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        30.0,
        100.0,
        PlaybackState::Playing,
        None,
    )));
    let revision = session.machine().media().revision();

    // The adapter resends a same-identity snapshot on its cadence. The position moved, but
    // nothing visible changed, so no Rune repaint should be scheduled.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        31.5,
        101.5,
        PlaybackState::Playing,
        None,
    )));
    assert_eq!(
        session.machine().media().revision(),
        revision,
        "position/timestamp-only snapshots must not repaint the media card"
    );
    assert!(
        (session.machine().media().playback_position_at(101.5) - 31.5).abs() < 1e-9,
        "the native clock must still consume the new position"
    );

    // A real state change still bumps the revision.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        31.5,
        102.0,
        PlaybackState::Paused,
        None,
    )));
    assert_ne!(session.machine().media().revision(), revision);
}

// REG-128: see docs/regressions.md
#[test]
fn disabling_browser_and_system_media_clears_the_selected_media_remote_card() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    let cover = artwork(140);
    let first = track(
        "Midnight City",
        10.0,
        100.0,
        PlaybackState::Playing,
        Some("art-1"),
    );
    let owner = MediaIdentity::from_track(&first);
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(first));
    session.dispatch(PlatformEvent::MediaArtworkUpdated {
        owner,
        artwork: cover,
    });
    assert!(session.machine().media().track().is_some());
    assert!(session.machine().media().has_artwork());
    assert!(session.machine().is_media_active());

    let config = AppConfig {
        universal_media_remote: false,
        ..AppConfig::default()
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(config)));

    assert!(
        session.machine().media().track().is_none(),
        "the disabled MediaRemote source must not leave a stale card"
    );
    assert!(!session.machine().media().has_artwork());
    assert!(!session.machine().media().is_playing());
    assert!(!session.machine().is_media_active());
}

#[test]
fn disabling_browser_and_system_media_keeps_an_actively_playing_native_track() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        "Midnight City",
        10.0,
        100.0,
        PlaybackState::Playing,
        Some("art-1"),
    )));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        "Outro", 20.0, 101.0,
    )));
    assert_eq!(
        session
            .machine()
            .media()
            .track()
            .map(|track| track.provider),
        Some(MediaProvider::AppleMusic)
    );

    let config = AppConfig {
        universal_media_remote: false,
        ..AppConfig::default()
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(config)));

    assert_eq!(
        session
            .machine()
            .media()
            .track()
            .map(|track| (track.provider, track.title.as_str())),
        Some((MediaProvider::AppleMusic, "Outro")),
        "disabling only the MediaRemote source must not erase a native track"
    );
    assert!(session.machine().is_media_active());
}

#[test]
fn app_config_enables_browser_media_by_default_for_the_new_truth_path() {
    let config = AppConfig::default();
    assert!(config.universal_media_remote);
}

// #134: probes are event-driven; a passive wake-band arm never probes.
#[test]
fn notch_open_emits_a_now_playing_probe_and_wake_arm_does_not() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        !session
            .platform()
            .commands()
            .contains(&glance_core::platform::PlatformCommand::ProbeMediaNowPlaying),
        "wake-band entry is not an audio transition and must not probe now-playing (#134)"
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::NotchClicked);
    assert!(
        session
            .platform()
            .commands()
            .contains(&glance_core::platform::PlatformCommand::ProbeMediaNowPlaying),
        "opening the notch with no native source playing must probe now-playing before content settles"
    );
}

#[test]
fn captured_snapshots_are_advanced_to_the_receipt_instant_never_anchored_on_adapter_time() {
    let mut playing = track("Midnight City", 30.0, 0.0, PlaybackState::Playing, None);
    playing.playback_rate = 1.5;
    playing.receipt_at(100.0, 0.4);
    assert!((playing.position_secs - 30.6).abs() < 1e-9);
    assert_eq!(playing.position_timestamp_secs, 100.0);

    let mut paused = track("Midnight City", 30.0, 0.0, PlaybackState::Paused, None);
    paused.receipt_at(100.0, 0.4);
    assert!((paused.position_secs - 30.0).abs() < 1e-9);
    assert_eq!(paused.position_timestamp_secs, 100.0);

    // A metadata-only position is never advanced from a zero placeholder.
    let mut unknown = track("Midnight City", 0.0, 0.0, PlaybackState::Playing, None);
    unknown.position_known = false;
    unknown.receipt_at(100.0, 0.4);
    assert_eq!(unknown.position_secs, 0.0);
}

// REG-003: see docs/regressions.md
#[test]
fn receipt_at_advances_by_a_measurement_age_over_a_minute() {
    let mut track = track("Long Video", 500.0, 0.0, PlaybackState::Playing, None);
    track.duration_secs = 1_420.0;
    // Helium can publish a measurement that is minutes old. There is no 60 s cap; the
    // age is real playing time up to the receipt instant.
    track.receipt_at(1_000.0, 427.37);
    assert!((track.position_secs - 927.37).abs() < 1e-6);
}

#[test]
fn a_measured_adapter_observation_reaches_the_clock_with_its_full_age() {
    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    let mut raw = track(
        "Helium Video",
        503.49,
        1_000.0,
        PlaybackState::Playing,
        None,
    );
    raw.duration_secs = 1_420.0;
    session.dispatch(PlatformEvent::MediaPlaybackObserved {
        track: raw,
        measured_age_secs: 427.37,
        receipt_latency_secs: 0.05,
    });
    assert!(
        (session.machine().media().playback_position_at(1_000.0) - 930.86).abs() < 1e-6,
        "503.49 s plus a 427.37 s measurement age is 930.86 s"
    );
    assert!((session.machine().media().playback_position_at(1_001.0) - 931.86).abs() < 1e-6);

    // Re-arbitrating after the measurement was consumed must not re-apply the old age.
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::PlayPause,
        now_secs: 1_001.0,
    });
    assert!((session.machine().media().playback_position_at(1_001.0) - 931.86).abs() < 1e-6);
    assert!((session.machine().media().playback_position_at(1_100.0) - 931.86).abs() < 1e-6);
}
