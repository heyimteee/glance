//! #135: one playback-rate clamp shared by the clock and the label schedule, and quiet
//! helper RSS/memory telemetry that never bumps the media view revision.

use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::NotchSession;
use glance_core::media::{
    MediaProvider, MediaState, MediaTrack, PlaybackClock, PlaybackContent, PlaybackObservation,
    PlaybackObservationAge, PlaybackState, RepeatMode, clamp_playback_rate as media_clamp,
};
use glance_core::media_adapter::{MediaHelperInfo, MediaHelperStatus};
use glance_core::media_clock::clamp_playback_rate as clock_clamp;
use glance_core::media_time::{clamp_playback_rate, next_label_second, next_update_due};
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

fn playing_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::Spotify,
        source_bundle_id: Some("com.spotify.client".into()),
        source_label: "Spotify".into(),
        track_id: "spotify:track:midnight-city".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up, We're Dreaming".into(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
}

fn new_session() -> NotchSession<FakePlatform> {
    NotchSession::start_with_config(
        AppConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    )
}

#[test]
fn helper_memory_telemetry_never_bumps_the_media_revision() {
    let mut session = new_session();
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(playing_track()));
    assert!(session.machine().media().is_playing());
    let revision = session.machine().media().revision();
    let phase = session.machine().phase();

    let active = MediaHelperInfo::active(24 * 1024 * 1024);
    session.dispatch(PlatformEvent::MediaHelperStatusChanged(active.clone()));
    assert_eq!(session.machine().media().helper_info(), &active);
    assert_eq!(
        session.machine().media().revision(),
        revision,
        "a helper status/RSS sample must never bump the media view revision"
    );
    assert_eq!(session.machine().phase(), phase);

    let updated = MediaHelperInfo::active(31 * 1024 * 1024);
    session.dispatch(PlatformEvent::MediaHelperStatusChanged(updated.clone()));
    assert_eq!(
        session.machine().media().helper_info().status,
        MediaHelperStatus::Active
    );
    assert_eq!(
        session.machine().media().helper_info().memory_bytes,
        Some(31 * 1024 * 1024)
    );
    assert_eq!(session.machine().media().revision(), revision);
    assert_eq!(session.machine().phase(), phase);
}

#[test]
fn helper_info_update_methods_are_quiet_and_reported() {
    let mut state = MediaState::new(true);
    let revision = state.revision();
    let active = MediaHelperInfo::active(24 * 1024 * 1024);
    assert!(state.set_helper_info(active.clone()));
    assert!(
        !state.set_helper_info(active.clone()),
        "identical sample is a no-op"
    );
    assert_eq!(state.helper_info(), &active);
    assert_eq!(state.revision(), revision);

    let updated = MediaHelperInfo::active(31 * 1024 * 1024);
    assert!(state.on_helper_info_updated(updated.clone()));
    assert_eq!(state.helper_info(), &updated);
    assert_eq!(state.revision(), revision);
}

#[test]
fn single_rate_clamp_keeps_clock_and_label_schedule_together_above_4x() {
    let rate = 16.0_f64;
    let clamped = clamp_playback_rate(rate);
    assert_eq!(clamped, 8.0);
    assert_eq!(clock_clamp(rate), clamped, "clock uses the shared clamp");
    assert_eq!(
        media_clamp(rate),
        clamped,
        "media re-exports the shared clamp"
    );

    let mut clock = PlaybackClock::new();
    clock.observe(
        PlaybackObservation {
            content: PlaybackContent::new(
                "Midnight City",
                "M83",
                "Hurry Up, We're Dreaming",
                600.0,
            ),
            position_secs: Some(0.0),
            duration_secs: 600.0,
            playback_state: PlaybackState::Playing,
            rate,
            age: PlaybackObservationAge::Receipt,
        },
        100.0,
    );
    assert_eq!(
        clock.rate(),
        clamped,
        "the clock clamps with the shared playback-rate clamp"
    );
    assert!((clock.elapsed_at(101.0) - clamped).abs() < 1e-9);

    let due = next_update_due(100.0, 0.0, true, false, rate).expect("playing label tick");
    let elapsed_at_due = clock.elapsed_at(due);
    assert!(
        (1.0..1.1).contains(&elapsed_at_due),
        "the label schedule must cross exactly one whole second at the shared clamp: \
         due={due}, elapsed={elapsed_at_due}"
    );
    assert_eq!(elapsed_at_due.floor() as u64, next_label_second(0.0));

    // Rates above the old 4x clock cap must agree between clock advance and label cadence.
    for rate in [5.0_f64, 16.0] {
        let clamped = clamp_playback_rate(rate);
        let mut clock = PlaybackClock::new();
        clock.observe(
            PlaybackObservation {
                content: PlaybackContent::new("Song", "Artist", "", 600.0),
                position_secs: Some(0.0),
                duration_secs: 600.0,
                playback_state: PlaybackState::Playing,
                rate,
                age: PlaybackObservationAge::Receipt,
            },
            200.0,
        );
        assert_eq!(clock.rate(), clamped, "rate {rate}: clock and clamp agree");
        let due = next_update_due(200.0, 0.0, true, false, rate).expect("label tick");
        let elapsed = clock.elapsed_at(due);
        assert!(
            elapsed >= 1.0 && elapsed < 1.0 + clamped * 0.01,
            "rate {rate}: wall deadline {due} lands on the next whole displayed second, \
             clock shows {elapsed}"
        );
    }
}
