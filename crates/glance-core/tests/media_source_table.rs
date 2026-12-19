//! #133: per-source partial snapshots and a source table with health and TTL.
//!
//! A metadata-only update must never erase known source-owned fields, and a source that
//! stops reporting while playing must leave the "playing at 100%" state. A stale native
//! source must also stop suppressing a live system Now Playing source past its TTL.

use std::time::Duration;

use glance_core::media::{
    MediaPartialSnapshot, MediaProvider, MediaState, PlaybackState, RepeatMode, SourceHealth,
};

fn playing_partial(
    title: &str,
    bundle: &str,
    label: &str,
    duration_secs: f64,
    position_secs: f64,
    timestamp_secs: f64,
    rate: f64,
) -> MediaPartialSnapshot {
    MediaPartialSnapshot {
        title: Some(title.into()),
        artist: Some("M83".into()),
        album: Some("Hurry Up, We're Dreaming".into()),
        duration_secs: Some(duration_secs),
        position_secs: Some(position_secs),
        position_known: Some(true),
        playback_state: Some(PlaybackState::Playing),
        playback_rate: Some(rate),
        shuffle: Some(true),
        repeat: Some(RepeatMode::All),
        source_bundle_id: Some(bundle.into()),
        source_label: Some(label.into()),
        timestamp_secs: Some(timestamp_secs),
    }
}

#[test]
fn metadata_only_partial_snapshot_preserves_known_shuffle_repeat_rate_and_duration() {
    let mut state = MediaState::new(true);
    state.apply_partial_snapshot(
        MediaProvider::Spotify,
        playing_partial(
            "Midnight City",
            "com.spotify.client",
            "Spotify",
            243.0,
            30.0,
            100.0,
            2.0,
        ),
        100.0,
    );
    let track = state.track().expect("initial playing track");
    assert!(state.is_playing());
    assert_eq!(track.shuffle, Some(true));
    assert_eq!(track.repeat, Some(RepeatMode::All));
    assert_eq!(track.playback_rate, 2.0);
    assert_eq!(track.duration_secs, 243.0);
    assert_eq!(
        state.source_health(MediaProvider::Spotify),
        SourceHealth::Healthy
    );

    // Metadata-only update: only title changes; every unknown field is absent (None).
    let metadata_only = MediaPartialSnapshot {
        title: Some("Midnight City (Remastered)".into()),
        ..MediaPartialSnapshot::default()
    };
    state.apply_partial_snapshot(MediaProvider::Spotify, metadata_only, 105.0);
    let track = state.track().expect("still selected after metadata update");
    assert_eq!(track.title, "Midnight City (Remastered)");
    assert_eq!(track.artist, "M83", "absent artist stays known");
    assert_eq!(
        track.shuffle,
        Some(true),
        "absent shuffle must not overwrite a known true"
    );
    assert_eq!(
        track.repeat,
        Some(RepeatMode::All),
        "absent repeat must not overwrite a known mode"
    );
    assert_eq!(
        track.playback_rate, 2.0,
        "absent rate must not overwrite a known rate"
    );
    assert_eq!(
        track.duration_secs, 243.0,
        "absent duration must not overwrite a known duration"
    );
    assert_eq!(track.position_secs, 30.0);
    assert!(track.position_known);
    assert_eq!(track.source_label, "Spotify");

    // A present field still updates the source-owned value.
    let explicit = MediaPartialSnapshot {
        shuffle: Some(false),
        repeat: Some(RepeatMode::One),
        playback_rate: Some(1.5),
        ..MediaPartialSnapshot::default()
    };
    state.apply_partial_snapshot(MediaProvider::Spotify, explicit, 106.0);
    let track = state.track().expect("still selected after explicit update");
    assert_eq!(track.shuffle, Some(false));
    assert_eq!(track.repeat, Some(RepeatMode::One));
    assert_eq!(track.playback_rate, 1.5);
    assert_eq!(track.duration_secs, 243.0);
}

#[test]
fn provider_stopping_while_playing_past_ttl_becomes_stale_and_leaves_playing() {
    let mut state = MediaState::new(true);
    state.set_source_ttl(MediaProvider::Spotify, Duration::from_secs(30));
    state.apply_partial_snapshot(
        MediaProvider::Spotify,
        playing_partial(
            "Midnight City",
            "com.spotify.client",
            "Spotify",
            3_600.0,
            10.0,
            100.0,
            1.0,
        ),
        100.0,
    );
    assert!(state.is_playing());
    assert_eq!(
        state.source_health(MediaProvider::Spotify),
        SourceHealth::Healthy
    );

    // Still inside the TTL: the source is healthy and playing.
    assert!(!state.evaluate_staleness(125.0));
    assert_eq!(
        state.source_health(MediaProvider::Spotify),
        SourceHealth::Healthy
    );
    assert!(state.is_playing());

    // Past the TTL with no fresh report: stale, demoted, and no longer selected.
    assert!(state.evaluate_staleness(140.0));
    assert_eq!(
        state.source_health(MediaProvider::Spotify),
        SourceHealth::Stale
    );
    assert!(!state.is_playing(), "stale source must leave the 100% pill");
    assert!(
        state.track().is_none(),
        "a stale source is not selectable while no live source exists"
    );
    assert!(!state.clock().is_active());

    // Last-known metadata is retained as source history, not as a playing session.
    let source = state
        .source_track(MediaProvider::Spotify)
        .expect("last known source retained");
    assert_eq!(source.title, "Midnight City");
    assert_eq!(source.playback_state, PlaybackState::Paused);
}

#[test]
fn playing_track_past_duration_plus_tolerance_becomes_ended() {
    let mut state = MediaState::new(true);
    state.set_source_ttl(MediaProvider::MediaRemote, Duration::from_secs(60));
    state.apply_partial_snapshot(
        MediaProvider::MediaRemote,
        playing_partial(
            "Short Clip",
            "net.imput.helium",
            "Helium",
            10.0,
            0.0,
            100.0,
            1.0,
        ),
        100.0,
    );
    assert!(state.is_playing());

    // 10 s duration + 2 s tolerance -> ended after 112 s; still healthy at 111 s.
    assert!(!state.evaluate_staleness(111.0));
    assert_eq!(
        state.source_health(MediaProvider::MediaRemote),
        SourceHealth::Healthy
    );
    assert!(state.is_playing());

    assert!(state.evaluate_staleness(113.0));
    assert_eq!(
        state.source_health(MediaProvider::MediaRemote),
        SourceHealth::Ended
    );
    assert!(!state.is_playing());
    assert!(state.track().is_none());
}

#[test]
fn stale_native_source_never_suppresses_a_playing_system_source() {
    let mut state = MediaState::new(true);
    state.set_source_ttl(MediaProvider::AppleMusic, Duration::from_secs(30));
    state.set_source_ttl(MediaProvider::MediaRemote, Duration::from_secs(60));

    state.apply_partial_snapshot(
        MediaProvider::AppleMusic,
        playing_partial(
            "Native Song",
            "com.apple.Music",
            "Apple Music",
            3_600.0,
            0.0,
            100.0,
            1.0,
        ),
        100.0,
    );
    // System Now Playing reports the same bundle while the native source is healthy:
    // it is stored for liveness but suppressed by the healthy native source.
    state.apply_partial_snapshot(
        MediaProvider::MediaRemote,
        playing_partial(
            "System Song",
            "com.apple.Music",
            "Music",
            3_600.0,
            12.0,
            140.0,
            1.0,
        ),
        140.0,
    );
    assert_eq!(
        state.track().expect("healthy native selected").provider,
        MediaProvider::AppleMusic,
        "healthy native source still wins the bundle dedupe"
    );
    assert_eq!(
        state.source_health(MediaProvider::MediaRemote),
        SourceHealth::Healthy
    );
    assert_eq!(
        state
            .source_track(MediaProvider::MediaRemote)
            .expect("system sample retained")
            .title,
        "System Song"
    );
    assert_eq!(
        state.sources().entry(MediaProvider::AppleMusic).ttl,
        Duration::from_secs(30)
    );
    assert_eq!(
        state
            .sources()
            .entry(MediaProvider::AppleMusic)
            .last_seen_secs,
        100.0
    );

    // The native source stops reporting past its TTL; the system source is still fresh.
    assert!(state.evaluate_staleness(175.0));
    assert_eq!(
        state.source_health(MediaProvider::AppleMusic),
        SourceHealth::Stale
    );
    assert_eq!(
        state.source_health(MediaProvider::MediaRemote),
        SourceHealth::Healthy
    );
    let selected = state.track().expect("system source takes over");
    assert_eq!(selected.provider, MediaProvider::MediaRemote);
    assert_eq!(selected.title, "System Song");
    assert!(state.is_playing());
}

#[test]
fn machine_evaluate_media_staleness_demotes_expired_track_and_reconciles_compact_pill() {
    use glance_core::clock::CoreTime;
    use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase};
    use glance_core::media::{MediaProvider, MediaTrack, RepeatMode};
    use glance_core::platform::PlatformEvent;

    let mut machine = NotchMachine::new(NotchConfig::default());
    let _ = machine.start_dormant(CoreTime::ZERO);
    let track = MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: MediaProvider::AppleMusic.bundle_id().map(str::to_string),
        source_label: MediaProvider::AppleMusic.display_name().to_string(),
        track_id: "stale-1".into(),
        title: "Expired".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_secs: 300.0,
        position_secs: 10.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    };
    let _ = machine.step(
        PlatformEvent::MediaPlaybackUpdated(track),
        CoreTime::from_secs_f64(1_000.0),
    );
    assert_eq!(machine.phase(), NotchPhase::CompactPill);
    assert!(machine.is_media_active());
    assert!(machine.media().is_playing());

    // Default source TTL is 60 seconds; at +120 s the silent source is stale and demoted.
    let effects = machine.evaluate_media_staleness(1_120.0);
    assert!(!machine.media().is_playing());
    assert!(!machine.is_media_active());
    assert_ne!(
        machine.phase(),
        NotchPhase::CompactPill,
        "stale media must reconcile the compact pill away"
    );
    assert!(
        !effects.is_empty() || machine.phase() != NotchPhase::CompactPill,
        "staleness reconciliation leaves the compact pill cleanly"
    );
    assert_eq!(
        machine.media().source_health(MediaProvider::AppleMusic),
        SourceHealth::Stale
    );
}
