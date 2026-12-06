//! Product events reach the diagnostic log through the domain seam: drive the real machine with
//! the process log started, then read the file a user would hand over. One test: the log is
//! process-wide state, so this binary owns it.

use std::fs;
use std::time::Duration;

use glance_core::diag::{self, Config};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::{FakePlatform, PlatformEvent};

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

fn playing_track(title: &str) -> MediaTrack {
    let provider = MediaProvider::Spotify;
    MediaTrack {
        provider,
        source_bundle_id: provider.bundle_id().map(str::to_string),
        source_label: provider.display_name().to_string(),
        track_id: "track-1".into(),
        title: title.into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: false,
        repeat: RepeatMode::Off,
        artwork_key: None,
    }
}

#[test]
fn settings_and_media_transitions_are_logged_with_codes_and_no_song_titles() {
    let dir = std::env::temp_dir().join(format!("glance-core-diag-events-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    let path = dir.join("Glance.log");
    assert!(diag::start(Config::new(&path)));

    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(playing_track(
        "A Very Private Song",
    )));
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::SettingsClosed);
    assert!(diag::flush(Duration::from_secs(2)));

    let log = fs::read_to_string(&path).expect("read log");
    assert!(
        !log.contains("A Very Private Song"),
        "song title leaked:\n{log}"
    );
    let selection = log
        .lines()
        .find(|line| line.contains(" code=media.selection ") && line.contains("state=Playing"))
        .unwrap_or_else(|| panic!("no media selection line:\n{log}"));
    assert!(selection.contains(" title=h:"), "{selection}");
    let open = log
        .find(" code=settings.open ")
        .expect("settings.open logged");
    let close = log
        .find(" code=settings.close ")
        .expect("settings.close logged");
    assert!(open < close, "open is logged before close");

    fs::remove_dir_all(&dir).ok();
}
