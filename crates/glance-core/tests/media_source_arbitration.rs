use glance_core::config::AppConfig;
use glance_core::display::{DisplayFullscreenState, DisplayGeometry, Rect};
use glance_core::machine::{NotchPhase, NotchSession};
use glance_core::media::{MediaCommand, MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};

const HELIUM_BUNDLE: &str = "net.imput.helium";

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

fn native_track(provider: MediaProvider, state: PlaybackState) -> MediaTrack {
    let (bundle, label) = match provider {
        MediaProvider::AppleMusic => ("com.apple.Music", "Apple Music"),
        MediaProvider::Spotify => ("com.spotify.client", "Spotify"),
        MediaProvider::MediaRemote => ("", "Now Playing"),
    };
    MediaTrack {
        provider,
        source_bundle_id: (!bundle.is_empty()).then(|| bundle.to_string()),
        source_label: label.to_string(),
        track_id: format!("{label}-track"),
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
        artwork_key: Some(format!("{label}-art")),
    }
}

fn system_track(bundle: Option<&str>, label: &str, state: PlaybackState) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::MediaRemote,
        source_bundle_id: bundle.map(str::to_string),
        source_label: label.to_string(),
        track_id: format!("system:{}", label.to_ascii_lowercase()),
        title: "Lofi Beats".into(),
        artist: "Chill Channel".into(),
        album: "YouTube".into(),
        duration_secs: 3_600.0,
        position_secs: 120.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: state,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
}

fn new_session(config: AppConfig) -> NotchSession<FakePlatform> {
    NotchSession::start_with_config(config, FakePlatform::new(vec![macbook_display()]))
}

fn fullscreen_on(bundle_ids: &[&str]) -> PlatformEvent {
    PlatformEvent::FullscreenStateChanged(vec![DisplayFullscreenState {
        display_uuid: "MACBOOK-UUID".into(),
        is_fullscreen: true,
        app_bundle_ids: bundle_ids.iter().map(|s| (*s).into()).collect(),
    }])
}

#[test]
fn track_source_identity_uses_real_bundle_and_label_with_unknown_fallback() {
    let spotify = native_track(MediaProvider::Spotify, PlaybackState::Playing);
    assert_eq!(
        spotify.source_bundle_id.as_deref(),
        Some("com.spotify.client")
    );
    assert_eq!(spotify.source_label, "Spotify");
    assert_eq!(spotify.resolved_source_label(), "Spotify");
    assert_eq!(spotify.resolved_bundle_id(), Some("com.spotify.client"));

    let helium = system_track(Some(HELIUM_BUNDLE), "Helium", PlaybackState::Playing);
    assert_eq!(helium.resolved_source_label(), "Helium");
    assert_eq!(helium.resolved_bundle_id(), Some(HELIUM_BUNDLE));

    let unknown = system_track(None, "", PlaybackState::Playing);
    assert_eq!(unknown.resolved_source_label(), "Now Playing");
    assert_eq!(unknown.resolved_bundle_id(), None);
}

#[test]
fn playing_native_source_beats_paused_system_source_and_transport_targets_native() {
    let mut session = new_session(AppConfig::default());
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        Some(HELIUM_BUNDLE),
        "Helium",
        PlaybackState::Paused,
    )));
    assert_eq!(
        session.machine().media().track().map(|t| &t.source_label),
        Some(&"Helium".to_string())
    );
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        MediaProvider::Spotify,
        PlaybackState::Playing,
    )));
    let track = session.machine().media().track().expect("native track");
    assert_eq!(track.provider, MediaProvider::Spotify);
    assert_eq!(
        track.source_bundle_id.as_deref(),
        Some("com.spotify.client")
    );
    assert_eq!(track.source_label, "Spotify");
    assert!(session.machine().media().is_playing());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::NextTrack,
        now_secs: 1_010.0,
    });
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SendMediaCommand {
                provider: MediaProvider::Spotify,
                command: MediaCommand::NextTrack,
            })
    );
}

#[test]
fn playing_system_source_beats_paused_native_source_and_uses_system_transport() {
    let mut session = new_session(AppConfig::default());
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        MediaProvider::AppleMusic,
        PlaybackState::Paused,
    )));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        Some(HELIUM_BUNDLE),
        "Helium",
        PlaybackState::Playing,
    )));
    let track = session.machine().media().track().expect("system track");
    assert_eq!(track.provider, MediaProvider::MediaRemote);
    assert_eq!(track.source_bundle_id.as_deref(), Some(HELIUM_BUNDLE));
    assert_eq!(track.source_label, "Helium");
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::PlayPause,
        now_secs: 1_010.0,
    });
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SendMediaCommand {
                provider: MediaProvider::MediaRemote,
                command: MediaCommand::PlayPause,
            })
    );
}

#[test]
fn system_now_playing_music_and_spotify_duplicates_are_ignored() {
    let mut session = new_session(AppConfig::default());
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        MediaProvider::Spotify,
        PlaybackState::Playing,
    )));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        Some("com.spotify.client"),
        "Spotify",
        PlaybackState::Playing,
    )));

    let track = session.machine().media().track().expect("native Spotify");
    assert_eq!(track.provider, MediaProvider::Spotify);
    assert_eq!(track.title, "Midnight City");
    assert_eq!(
        session
            .machine()
            .media()
            .track()
            .expect("native Spotify track")
            .source_label,
        "Spotify"
    );

    // A paused native Apple Music track must not be resurrected as playing by a
    // duplicate Music report on the system path.
    let mut session = new_session(AppConfig::default());
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        MediaProvider::AppleMusic,
        PlaybackState::Paused,
    )));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        Some("com.apple.Music"),
        "Music",
        PlaybackState::Playing,
    )));
    let track = session.machine().media().track().expect("native Music");
    assert_eq!(track.provider, MediaProvider::AppleMusic);
    assert_eq!(track.playback_state, PlaybackState::Paused);
    assert!(!session.machine().media().is_playing());
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn system_music_report_is_used_when_no_native_session_exists() {
    let mut session = new_session(AppConfig::default());
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        Some("com.apple.Music"),
        "Music",
        PlaybackState::Playing,
    )));
    let track = session
        .machine()
        .media()
        .track()
        .expect("system Music fallback");
    assert_eq!(track.provider, MediaProvider::MediaRemote);
    assert_eq!(track.source_label, "Music");
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
}

#[test]
fn pausing_native_player_hands_selection_to_still_playing_system_source() {
    let mut session = new_session(AppConfig::default());
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        Some(HELIUM_BUNDLE),
        "Helium",
        PlaybackState::Playing,
    )));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        MediaProvider::Spotify,
        PlaybackState::Playing,
    )));
    assert_eq!(
        session
            .machine()
            .media()
            .track()
            .expect("native selection")
            .provider,
        MediaProvider::Spotify
    );

    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::PlayPause,
        now_secs: 1_010.0,
    });
    let track = session
        .machine()
        .media()
        .track()
        .expect("system selection after native pause");
    assert_eq!(track.provider, MediaProvider::MediaRemote);
    assert_eq!(track.source_label, "Helium");
    assert!(session.machine().media().is_playing());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::MediaPauseIdleGrace)
            .is_none(),
        "handoff to a playing system source must cancel the native pause grace"
    );
}

#[test]
fn clearing_native_source_falls_back_to_playing_system_source() {
    let mut session = new_session(AppConfig::default());
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        Some(HELIUM_BUNDLE),
        "Helium",
        PlaybackState::Playing,
    )));
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(native_track(
        MediaProvider::Spotify,
        PlaybackState::Playing,
    )));
    assert_eq!(
        session
            .machine()
            .media()
            .track()
            .expect("native Spotify selection")
            .provider,
        MediaProvider::Spotify
    );

    session.dispatch(PlatformEvent::MediaSourceCleared {
        provider: MediaProvider::Spotify,
    });
    let track = session.machine().media().track().expect("Helium fallback");
    assert_eq!(track.provider, MediaProvider::MediaRemote);
    assert_eq!(track.source_label, "Helium");
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    session.dispatch(PlatformEvent::MediaSourceCleared {
        provider: MediaProvider::MediaRemote,
    });
    assert!(session.machine().media().track().is_none());
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::MediaPauseIdleGrace)
            .is_none()
    );
}

#[test]
fn fullscreen_auto_hide_uses_selected_track_real_system_bundle() {
    let config = AppConfig {
        fullscreen_auto_hide: glance_core::config::FullscreenAutoHide::NowPlayingOnly,
        ..AppConfig::default()
    };
    let mut session = new_session(config);
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        Some(HELIUM_BUNDLE),
        "Helium",
        PlaybackState::Playing,
    )));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // Unrelated full-screen app does not hide browser media.
    session.dispatch(fullscreen_on(&["com.apple.Safari"]));
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // The real browser bundle from the selected system track hides the pill.
    session.dispatch(fullscreen_on(&[HELIUM_BUNDLE]));
    assert!(session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // An unknown system source without a bundle cannot match a full-screen app.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        None,
        "",
        PlaybackState::Playing,
    )));
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
}

#[test]
fn unknown_system_source_is_selectable_with_generic_label_and_zero_extra_timers() {
    let mut session = new_session(AppConfig::default());
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(system_track(
        None,
        "",
        PlaybackState::Playing,
    )));

    let track = session
        .machine()
        .media()
        .track()
        .expect("unknown system track");
    assert_eq!(track.provider, MediaProvider::MediaRemote);
    assert_eq!(track.resolved_source_label(), "Now Playing");
    assert_eq!(track.resolved_bundle_id(), None);
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn media_helper_status_is_exposed_and_disable_resets_to_disabled() {
    use glance_core::media_adapter::{MediaHelperInfo, MediaHelperStatus};

    let mut session = new_session(AppConfig::default());
    assert_eq!(
        session.machine().media().helper_info().status,
        MediaHelperStatus::Idle,
        "enabled-by-default Browser & System Media starts idle, not running"
    );

    let active = MediaHelperInfo::active(24 * 1024 * 1024);
    session.dispatch(PlatformEvent::MediaHelperStatusChanged(active.clone()));
    assert_eq!(session.machine().media().helper_info(), &active);
    assert_eq!(
        session.machine().media().helper_info().memory_bytes,
        Some(24 * 1024 * 1024)
    );

    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(AppConfig {
        universal_media_remote: false,
        ..AppConfig::default()
    })));
    assert_eq!(
        session.machine().media().helper_info().status,
        MediaHelperStatus::Disabled
    );
    assert_eq!(session.machine().media().helper_info().memory_bytes, None);
}
