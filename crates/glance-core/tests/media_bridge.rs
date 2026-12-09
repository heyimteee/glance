use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession};
use glance_core::media::{
    DEFAULT_PAUSE_IDLE_GRACE, DecodedArtwork, MediaCommand, MediaIdentity, MediaProvider,
    MediaTrack, PlaybackState, RepeatMode, bound_rgba_and_extract_accent,
};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind, TrayAction};

fn macbook_display() -> DisplayGeometry {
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

fn sample_artwork() -> DecodedArtwork {
    let rgba = [213u8, 140, 110, 255].repeat(16 * 16);
    bound_rgba_and_extract_accent(&rgba, 16, 16).expect("bounded sample artwork")
}

fn artwork_with(seed: u8) -> DecodedArtwork {
    let rgba = [seed, seed.wrapping_add(8), seed.wrapping_add(16), 255].repeat(16 * 16);
    bound_rgba_and_extract_accent(&rgba, 16, 16).expect("bounded sample artwork")
}

fn sample_track(provider: MediaProvider, state: PlaybackState) -> MediaTrack {
    MediaTrack {
        provider,
        source_bundle_id: provider.bundle_id().map(str::to_string),
        source_label: provider.display_name().to_string(),
        track_id: "track-1".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up, We're Dreaming".into(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: state,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: Some("art-1".into()),
    }
}

#[test]
fn playback_start_wakes_from_warm_and_deep_dormant_into_compact_pill() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // Wake from WarmDormant on Spotify Playing.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::Spotify,
        PlaybackState::Playing,
    )));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.machine().media().is_playing());
    assert!(session.platform().overlay_visible());
    assert!(session.platform().pending_timers().is_empty());

    // Stop playback and enter DeepDormant.
    session.dispatch(PlatformEvent::MediaPlaybackCleared);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("deep dormant timer");
    session.dispatch(deep);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());

    // Wake from DeepDormant on Apple Music Playing.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::AppleMusic,
        PlaybackState::Playing,
    )));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(!session.platform().gpu_parked());
    assert!(session.platform().overlay_visible());
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn pause_idle_grace_returns_compact_pill_to_dormant_and_fences_stale_attempts() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::AppleMusic,
        PlaybackState::Playing,
    )));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    session.platform_mut().clear_commands();

    // Pause #1 -> stays CompactPill and schedules a single MediaPauseIdleGrace timer.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::AppleMusic,
        PlaybackState::Paused,
    )));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.machine().media().is_paused());
    let (stale_attempt, delay) = session
        .platform()
        .pending_timer(TimerKind::MediaPauseIdleGrace)
        .expect("pause idle grace timer must be scheduled");
    assert_eq!(delay, DEFAULT_PAUSE_IDLE_GRACE);

    // Resume before grace expires -> cancels pause grace timer cleanly.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::AppleMusic,
        PlaybackState::Playing,
    )));
    assert!(session.platform().pending_timers().is_empty());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::CancelTimer {
                kind: TimerKind::MediaPauseIdleGrace
            })
    );

    // Pause #2 -> schedules new attempt; late stale attempt must be ignored.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::AppleMusic,
        PlaybackState::Paused,
    )));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::MediaPauseIdleGrace,
        attempt: stale_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().commands().is_empty());

    // Live pause grace expires -> transitions CompactPill -> WarmDormant (arming DeepDormant).
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::MediaPauseIdleGrace)
        .expect("live pause grace timer");
    session.dispatch(fired);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::MediaPauseIdleGrace)
            .is_none()
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some()
    );
}

#[test]
fn pause_grace_expiring_while_expanded_keeps_notch_open_and_collapses_straight_to_warm_dormant() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::Spotify,
        PlaybackState::Playing,
    )));
    session.dispatch(PlatformEvent::NotchClicked);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Pause while expanded and let grace expire -> remains expanded until user closes.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::Spotify,
        PlaybackState::Paused,
    )));
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::MediaPauseIdleGrace)
        .expect("pause grace timer");
    session.dispatch(fired);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(!session.machine().has_live_activity());

    // Closing expanded notch now goes straight to WarmDormant (not CompactPill).
    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn transport_commands_dispatch_to_active_provider_and_update_optimistic_state() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::AppleMusic,
        PlaybackState::Playing,
    )));
    session.dispatch(PlatformEvent::NotchClicked);
    session.platform_mut().clear_commands();

    // Next & Previous dispatch to active provider.
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::NextTrack,
        now_secs: 1_010.0,
    });
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::PreviousTrack,
        now_secs: 1_011.0,
    });
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SendMediaCommand {
                provider: MediaProvider::AppleMusic,
                command: MediaCommand::NextTrack,
            })
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SendMediaCommand {
                provider: MediaProvider::AppleMusic,
                command: MediaCommand::PreviousTrack,
            })
    );

    // Seek clamps cleanly within 0..=duration_secs.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::Seek {
            position_secs: 999.0,
        },
        now_secs: 1_012.0,
    });
    let track = session.machine().media().track().expect("active track");
    assert_eq!(track.position_secs, 243.0);
    assert_eq!(track.position_timestamp_secs, 1_012.0);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::SendMediaCommand {
            provider: MediaProvider::AppleMusic,
            command: MediaCommand::Seek {
                position_secs: 243.0,
            },
        }]
    );

    // Shuffle & Repeat toggle optimistically and dispatch commands.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::ToggleShuffle,
        now_secs: 1_013.0,
    });
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::CycleRepeat,
        now_secs: 1_013.0,
    });
    let track = session.machine().media().track().expect("active track");
    assert_eq!(track.shuffle, Some(true));
    assert_eq!(track.repeat, Some(RepeatMode::All));

    // PlayPause toggles Playing -> Paused, emits SendMediaCommand, and arms pause grace.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::PlayPause,
        now_secs: 1_015.0,
    });
    assert!(session.machine().media().is_paused());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::MediaPauseIdleGrace)
            .is_some()
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SendMediaCommand {
                provider: MediaProvider::AppleMusic,
                command: MediaCommand::PlayPause,
            })
    );
}

// REG-198: see docs/regressions.md
#[test]
fn artwork_decoded_for_a_previous_track_never_attaches_to_the_current_track() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    let track_a = sample_track(MediaProvider::Spotify, PlaybackState::Playing);
    let identity_a = MediaIdentity::from_track(&track_a);
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track_a));

    // Track A is replaced by track B while A's cover is still being decoded off-thread.
    let mut track_b = sample_track(MediaProvider::Spotify, PlaybackState::Playing);
    track_b.track_id = "track-2".into();
    track_b.title = "Outro".into();
    let identity_b = MediaIdentity::from_track(&track_b);
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track_b));
    assert!(!session.machine().media().has_artwork());

    let revision_before = session.machine().media().revision();
    session.platform_mut().clear_commands();

    // A's slow cover lands after the switch. It must be dropped, not shown for B.
    session.dispatch(PlatformEvent::MediaArtworkUpdated {
        owner: identity_a,
        artwork: artwork_with(11),
    });
    assert!(
        !session.machine().media().has_artwork(),
        "artwork decoded for the previous track must never attach to the new one"
    );
    assert_eq!(session.machine().media().artwork_fingerprint(), None);
    assert_eq!(
        session.machine().media().revision(),
        revision_before,
        "a dropped cover must not rebuild the notch or schedule a present/wake"
    );
    assert!(session.platform().commands().is_empty());
    assert!(session.platform().pending_timers().is_empty());

    // B's own cover still attaches and is visible.
    let cover_b = artwork_with(200);
    let fingerprint_b = cover_b.fingerprint;
    session.dispatch(PlatformEvent::MediaArtworkUpdated {
        owner: identity_b,
        artwork: cover_b,
    });
    assert_eq!(
        session.machine().media().artwork_fingerprint(),
        Some(fingerprint_b)
    );
    assert!(session.machine().media().revision() > revision_before);
}

// REG-198: see docs/regressions.md
#[test]
fn artwork_dropped_for_the_wrong_track_returns_when_its_owner_is_selected_again() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    let track_a = sample_track(MediaProvider::Spotify, PlaybackState::Playing);
    let identity_a = MediaIdentity::from_track(&track_a);
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track_a.clone()));

    // Skip forward to B while A's cover is still being decoded off-thread.
    let mut track_b = sample_track(MediaProvider::Spotify, PlaybackState::Playing);
    track_b.track_id = "track-2".into();
    track_b.title = "Outro".into();
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track_b));

    let revision_before = session.machine().media().revision();
    session.platform_mut().clear_commands();
    let cover_a = artwork_with(77);
    let fingerprint_a = cover_a.fingerprint;
    session.dispatch(PlatformEvent::MediaArtworkUpdated {
        owner: identity_a,
        artwork: cover_a,
    });
    assert!(
        !session.machine().media().has_artwork(),
        "B must not show the cover decoded for A"
    );
    assert_eq!(
        session.machine().media().revision(),
        revision_before,
        "caching A's cover for later must not rebuild the notch now"
    );
    assert!(session.platform().commands().is_empty());
    assert!(session.platform().pending_timers().is_empty());

    // Skip back to A without any new artwork delivery: A's own cover is still there.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track_a));
    assert_eq!(
        session.machine().media().artwork_fingerprint(),
        Some(fingerprint_a),
        "a quick skip back to A must show A's cover, not the generated fallback"
    );
    assert!(session.machine().media().revision() > revision_before);
}

#[test]
fn artwork_update_and_opt_in_universal_media_remote_config_toggle_cleanly() {
    let mut session = NotchSession::start_with_config(
        AppConfig {
            universal_media_remote: false,
            ..AppConfig::default()
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    assert!(!session.machine().media().universal_media_remote());
    assert!(
        !session
            .platform()
            .commands()
            .iter()
            .any(|c| matches!(c, PlatformCommand::SetUniversalMediaRemote { .. })),
        "an explicit universal_media_remote=false must emit zero MediaRemote activation commands"
    );

    // Artwork update records the decoded cover/accent and bumps revision once.
    let track = sample_track(MediaProvider::Spotify, PlaybackState::Playing);
    let owner = MediaIdentity::from_track(&track);
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track));
    let rev0 = session.machine().media().revision();
    let artwork = sample_artwork();
    let accent = artwork.accent;
    session.dispatch(PlatformEvent::MediaArtworkUpdated { owner, artwork });
    assert_eq!(session.machine().media().accent(), accent);
    assert!(session.machine().media().has_artwork());
    assert!(session.machine().media().revision() > rev0);

    // Enabling universal_media_remote in config emits SetUniversalMediaRemote { enabled: true }.
    session.platform_mut().clear_commands();
    let enabled_cfg = AppConfig {
        universal_media_remote: true,
        ..AppConfig::default()
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(enabled_cfg.clone())));
    assert!(session.machine().media().universal_media_remote());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetUniversalMediaRemote { enabled: true })
    );

    // Quit cancels pending MediaPauseIdleGrace timer cleanly.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::Spotify,
        PlaybackState::Playing,
    )));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        MediaProvider::Spotify,
        PlaybackState::Paused,
    )));
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::MediaPauseIdleGrace)
            .is_some()
    );
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TrayAction(TrayAction::Quit));
    assert!(session.platform().pending_timers().is_empty());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::CancelTimer {
                kind: TimerKind::MediaPauseIdleGrace
            })
    );
}
