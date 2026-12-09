//! #181: shuffle/repeat are shown and dispatched only when known (spec #88 US25).

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::NotchSession;
use glance_core::media::{
    MEDIA_REMOTE_ADVANCE_REPEAT_COMMAND, MEDIA_REMOTE_ADVANCE_SHUFFLE_COMMAND, MediaCommand,
    MediaProvider, MediaTrack, PlaybackState, RepeatMode, post_command_refresh_required,
};
use glance_core::media_adapter::{AdapterEvent, parse_adapter_line};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};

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

fn track(provider: MediaProvider, shuffle: Option<bool>, repeat: Option<RepeatMode>) -> MediaTrack {
    let (bundle, label) = match provider {
        MediaProvider::AppleMusic => ("com.apple.Music", "Apple Music"),
        MediaProvider::Spotify => ("com.spotify.client", "Spotify"),
        MediaProvider::MediaRemote => ("net.imput.helium", "Helium"),
    };
    MediaTrack {
        provider,
        source_bundle_id: Some(bundle.to_string()),
        source_label: label.to_string(),
        track_id: format!("{label}-track"),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up, We're Dreaming".into(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle,
        repeat,
        artwork_key: None,
    }
}

fn session_with(track: MediaTrack) -> NotchSession<FakePlatform> {
    let mut session = NotchSession::start_with_config(
        glance_core::config::AppConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track));
    session.platform_mut().clear_commands();
    session
}

// REG-T181-1
#[test]
fn media_remote_adapter_payload_without_reported_modes_never_fabricates_shuffle_or_repeat() {
    let line = r#"{"playbackRate":1,"album":"","elapsedTime":21.0,"timestamp":"2026-11-25T08:53:44Z","bundleIdentifier":"net.imput.helium","title":"Lofi Beats","duration":1420.04,"artist":"Chill Channel","contentItemIdentifier":"browser-1","playing":true}"#;
    let AdapterEvent::Snapshot(snapshot) = parse_adapter_line(line) else {
        panic!("expected parsed snapshot");
    };
    let track = snapshot.track;
    assert_eq!(track.provider, MediaProvider::MediaRemote);
    assert_eq!(track.shuffle, None, "unknown shuffle must stay unknown");
    assert_eq!(track.repeat, None, "unknown repeat must stay unknown");
    assert!(!track.shuffle_known());
    assert!(!track.repeat_known());
}

// REG-T181-1
#[test]
fn media_remote_adapter_payload_with_reported_modes_preserves_them() {
    // MediaRemoteAdapter emits shuffleMode (1=off, 2=titles, 3=albums) and
    // repeatMode (1=off, 2=one, 3=all/playlist) only when the source reports them.
    let line = r#"{"playbackRate":1,"album":"","elapsedTime":21.0,"timestamp":"2026-11-25T08:53:44Z","bundleIdentifier":"com.example.player","title":"Song","duration":200,"artist":"Artist","contentItemIdentifier":"native-1","playing":true,"shuffleMode":2,"repeatMode":2}"#;
    let AdapterEvent::Snapshot(snapshot) = parse_adapter_line(line) else {
        panic!("expected parsed snapshot");
    };
    assert_eq!(snapshot.track.shuffle, Some(true));
    assert_eq!(snapshot.track.repeat, Some(RepeatMode::One));
    assert!(snapshot.track.shuffle_known());
    assert!(snapshot.track.repeat_known());

    let off_line = r#"{"playbackRate":1,"album":"","elapsedTime":21.0,"timestamp":"2026-11-25T08:53:44Z","bundleIdentifier":"com.example.player","title":"Song","duration":200,"artist":"Artist","contentItemIdentifier":"native-1","playing":true,"shuffleMode":1,"repeatMode":1}"#;
    let AdapterEvent::Snapshot(off) = parse_adapter_line(off_line) else {
        panic!("expected parsed snapshot");
    };
    assert_eq!(off.track.shuffle, Some(false));
    assert_eq!(off.track.repeat, Some(RepeatMode::Off));
}

// REG-T181-1
#[test]
fn unknown_shuffle_and_repeat_never_dispatch_dead_transport_commands() {
    let mut session = session_with(track(MediaProvider::MediaRemote, None, None));
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::ToggleShuffle,
        now_secs: 1_010.0,
    });
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::CycleRepeat,
        now_secs: 1_010.0,
    });
    let commands = session.platform().commands();
    assert!(
        !commands.iter().any(|command| matches!(
            command,
            PlatformCommand::SendMediaCommand {
                command: MediaCommand::ToggleShuffle | MediaCommand::CycleRepeat,
                ..
            }
        )),
        "unknown shuffle/repeat must not dispatch dead commands: {commands:?}"
    );
    let active = session.machine().media().track().expect("active track");
    assert_eq!(active.shuffle, None);
    assert_eq!(active.repeat, None);
}

// REG-T181-1
#[test]
fn known_native_shuffle_and_repeat_toggle_and_dispatch() {
    let mut session = session_with(track(
        MediaProvider::Spotify,
        Some(true),
        Some(RepeatMode::All),
    ));
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::ToggleShuffle,
        now_secs: 1_010.0,
    });
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::CycleRepeat,
        now_secs: 1_010.0,
    });
    let active = session.machine().media().track().expect("active track");
    assert_eq!(active.shuffle, Some(false));
    assert_eq!(active.repeat, Some(RepeatMode::One));
    let commands = session.platform().commands();
    assert!(commands.contains(&PlatformCommand::SendMediaCommand {
        provider: MediaProvider::Spotify,
        command: MediaCommand::ToggleShuffle,
    }));
    assert!(commands.contains(&PlatformCommand::SendMediaCommand {
        provider: MediaProvider::Spotify,
        command: MediaCommand::CycleRepeat,
    }));

    // Apple Music preserves the same known-state contract.
    let mut session = session_with(track(
        MediaProvider::AppleMusic,
        Some(false),
        Some(RepeatMode::Off),
    ));
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::ToggleShuffle,
        now_secs: 1_010.0,
    });
    session.dispatch(PlatformEvent::MediaTransport {
        command: MediaCommand::CycleRepeat,
        now_secs: 1_010.0,
    });
    let active = session.machine().media().track().expect("active track");
    assert_eq!(active.shuffle, Some(true));
    assert_eq!(active.repeat, Some(RepeatMode::All));
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SendMediaCommand {
                provider: MediaProvider::AppleMusic,
                command: MediaCommand::CycleRepeat,
            })
    );
}

// REG-T181-1
#[test]
fn media_remote_transport_uses_advance_commands_not_hardcoded_mode_3() {
    assert_eq!(MEDIA_REMOTE_ADVANCE_SHUFFLE_COMMAND, 7);
    assert_eq!(MEDIA_REMOTE_ADVANCE_REPEAT_COMMAND, 6);
    assert_eq!(
        MediaCommand::ToggleShuffle.media_remote_command_code(),
        Some(MEDIA_REMOTE_ADVANCE_SHUFFLE_COMMAND)
    );
    assert_eq!(
        MediaCommand::CycleRepeat.media_remote_command_code(),
        Some(MEDIA_REMOTE_ADVANCE_REPEAT_COMMAND)
    );
    assert_eq!(MediaCommand::PlayPause.media_remote_command_code(), Some(2));
    assert_eq!(MediaCommand::NextTrack.media_remote_command_code(), Some(4));
    assert_eq!(
        MediaCommand::PreviousTrack.media_remote_command_code(),
        Some(5)
    );
    assert_eq!(
        MediaCommand::Seek { position_secs: 1.0 }.media_remote_command_code(),
        None,
        "seek uses MRMediaRemoteSetElapsedTime, not a command code"
    );
}

// REG-T181-1
#[test]
fn native_shuffle_repeat_toggles_require_an_immediate_refresh() {
    for provider in [MediaProvider::AppleMusic, MediaProvider::Spotify] {
        assert!(post_command_refresh_required(
            provider,
            MediaCommand::ToggleShuffle
        ));
        assert!(post_command_refresh_required(
            provider,
            MediaCommand::CycleRepeat
        ));
    }
    assert!(!post_command_refresh_required(
        MediaProvider::MediaRemote,
        MediaCommand::ToggleShuffle
    ));
}

// REG-T181-1
#[test]
fn legacy_track_json_without_modes_deserializes_as_unknown_not_fabricated() {
    let known = track(MediaProvider::Spotify, Some(true), Some(RepeatMode::All));
    let mut value = serde_json::to_value(&known).expect("serialize track");
    value
        .as_object_mut()
        .expect("track object")
        .remove("shuffle");
    value
        .as_object_mut()
        .expect("track object")
        .remove("repeat");
    let decoded: MediaTrack =
        serde_json::from_value(value).expect("legacy track without modes must still decode");
    assert_eq!(decoded.shuffle, None);
    assert_eq!(decoded.repeat, None);
}
