//! Live macOS native media provider tests (`harness = false` on main thread).
//!
//! Verifies:
//! 1. Pure notification payload parsing (including Spotify duration ms -> s & Apple Music Total Time ms -> s).
//! 2. `NSDistributedNotificationCenter` observer registration and clean RAII teardown.
//! 3. `NSRunningApplication` guard ensures probing & transport dispatch NEVER auto-launch Apple Music or Spotify.
//! 4. Opt-in `universal_media_remote` defaults to unloaded (zero MediaRemote overhead by default).

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::{Arc, Mutex};

    use glance_core::media::{MediaCommand, MediaProvider, PlaybackState};
    use glance_macos::media::{
        APPLE_MUSIC_BUNDLE_ID, MediaMonitor, MediaUpdate, RawNotificationFields, SPOTIFY_BUNDLE_ID,
        is_app_running, parse_notification_fields,
    };

    // 1. Pure notification parsing: Spotify duration is in milliseconds -> seconds!
    let spotify_track = parse_notification_fields(
        MediaProvider::Spotify,
        &RawNotificationFields {
            player_state: Some("Playing".into()),
            name: Some("Blinding Lights".into()),
            artist: Some("The Weeknd".into()),
            album: Some("After Hours".into()),
            track_id: Some("spotify:track:0VjIjW4GlUZAMYd2vXMi3b".into()),
            duration_raw: Some(200_040.0),
            duration_is_ms: true,
            position_secs: Some(32.5),
        },
    )
    .expect("parse Spotify notification");
    assert_eq!(spotify_track.provider, MediaProvider::Spotify);
    assert_eq!(spotify_track.playback_state, PlaybackState::Playing);
    assert_eq!(
        spotify_track.source_bundle_id.as_deref(),
        Some(SPOTIFY_BUNDLE_ID),
        "native Spotify tracks must expose their real source bundle"
    );
    assert_eq!(spotify_track.source_label, "Spotify");
    assert!((spotify_track.duration_secs - 200.04).abs() < 1e-3);
    assert!((spotify_track.position_secs - 32.5).abs() < 1e-6);

    // Apple Music notification: Total Time is also milliseconds -> seconds!
    let am_track = parse_notification_fields(
        MediaProvider::AppleMusic,
        &RawNotificationFields {
            player_state: Some("Paused".into()),
            name: Some("Get Lucky".into()),
            artist: Some("Daft Punk".into()),
            album: Some("Random Access Memories".into()),
            track_id: Some("123456789".into()),
            duration_raw: Some(369_626.0),
            duration_is_ms: true,
            position_secs: Some(12.0),
        },
    )
    .expect("parse Apple Music notification");
    assert_eq!(am_track.provider, MediaProvider::AppleMusic);
    assert_eq!(am_track.playback_state, PlaybackState::Paused);
    assert_eq!(
        am_track.source_bundle_id.as_deref(),
        Some(APPLE_MUSIC_BUNDLE_ID)
    );
    assert_eq!(am_track.source_label, "Apple Music");
    assert!((am_track.duration_secs - 369.626).abs() < 1e-3);

    // 2. Snapshot whether Music / Spotify are currently running BEFORE creating MediaMonitor.
    let music_before = is_app_running(APPLE_MUSIC_BUNDLE_ID);
    let spotify_before = is_app_running(SPOTIFY_BUNDLE_ID);

    // 3. Register real NSDistributedNotificationCenter observers with universal_media_remote=false.
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let mut monitor = MediaMonitor::new(
        false,
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    assert_eq!(
        monitor.observer_count(),
        2,
        "MediaMonitor must register both Apple Music and Spotify distributed observers"
    );
    assert!(
        !monitor.is_media_remote_loaded(),
        "default universal_media_remote=false must never dlopen MediaRemote.framework"
    );

    // 4. Probing running players & sending transport to non-running players must NEVER auto-launch them.
    monitor.probe_running_players();
    if !music_before {
        monitor.send_command(MediaProvider::AppleMusic, MediaCommand::PlayPause);
    }
    if !spotify_before {
        monitor.send_command(MediaProvider::Spotify, MediaCommand::PlayPause);
    }
    // Wait briefly for any queued worker task to finish, then confirm neither player was launched.
    monitor.shutdown();

    let music_after = is_app_running(APPLE_MUSIC_BUNDLE_ID);
    let spotify_after = is_app_running(SPOTIFY_BUNDLE_ID);
    assert_eq!(
        music_before, music_after,
        "MediaMonitor must NEVER auto-launch Apple Music"
    );
    assert_eq!(
        spotify_before, spotify_after,
        "MediaMonitor must NEVER auto-launch Spotify"
    );

    // 5. Opt-in universal MediaRemote toggles cleanly without crashing and unloads on disable.
    monitor.set_universal_media_remote(true);
    let mr_loaded = monitor.is_media_remote_loaded();
    monitor.set_universal_media_remote(false);
    assert!(
        !monitor.is_media_remote_loaded(),
        "disabling universal_media_remote must unload MediaRemote.framework handle"
    );

    // 6. RAII drop removes NSDistributedNotificationCenter observers cleanly across repeated cycles.
    drop(monitor);
    for _ in 0..5 {
        let cycle = MediaMonitor::new(false, Arc::new(|_| {}));
        assert_eq!(cycle.observer_count(), 2);
        assert!(!cycle.is_media_remote_loaded());
        drop(cycle);
    }

    eprintln!(
        "media_live OK: music_running={music_after}, spotify_running={spotify_after}, mr_opt_in_loaded={mr_loaded}, updates={}",
        updates.lock().map(|g| g.len()).unwrap_or(0)
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
