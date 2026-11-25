use glance_core::config::AppConfig;
use glance_core::media::PlaybackState;
use glance_core::media_adapter::{
    ADAPTER_MAX_ARTWORK_BYTES, ADAPTER_MAX_LINE_BYTES, AdapterEvent, MediaHelperInfo,
    MediaHelperStatus, parse_adapter_line, system_source_label,
};

const HELIUM_BUNDLE: &str = "net.imput.helium";
/// Valid 1×1 transparent PNG used only to prove bounded artwork decode.
const ONE_PIXEL_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn payload(title: &str, artist: &str, playing: bool) -> String {
    format!(
        r#"{{"playbackRate":{},"album":"","elapsedTime":21.046602,"timestamp":"2026-11-25T08:53:44Z","bundleIdentifier":"{HELIUM_BUNDLE}","processIdentifier":1603,"title":"{title}","duration":1420.04,"artist":"{artist}","contentItemIdentifier":"5A0F9E90-4AAB-45BF-A35D-FD9B7B036BD6","playing":{playing}}}"#,
        if playing { 1 } else { 0 }
    )
}

fn parse_track(line: &str) -> AdapterEvent {
    parse_adapter_line(line)
}

#[test]
fn parses_browser_now_playing_payload_with_source_identity() {
    let line = payload("Imagination and Counters", "Chill Channel", true);
    let AdapterEvent::Snapshot(snapshot) = parse_track(&line) else {
        panic!("expected parsed browser snapshot");
    };
    let snapshot = *snapshot;
    let track = snapshot.track;
    assert_eq!(track.title, "Imagination and Counters");
    assert_eq!(track.artist, "Chill Channel");
    assert_eq!(track.playback_state, PlaybackState::Playing);
    assert_eq!(track.source_bundle_id.as_deref(), Some(HELIUM_BUNDLE));
    assert_eq!(track.source_label, "Helium");
    assert_eq!(track.track_id, "5A0F9E90-4AAB-45BF-A35D-FD9B7B036BD6");
    assert!((track.duration_secs - 1420.04).abs() < 1e-3);
    assert!((track.position_secs - 21.046602).abs() < 1e-3);
    assert_eq!(track.resolved_bundle_id(), Some(HELIUM_BUNDLE));
    assert_eq!(track.resolved_source_label(), "Helium");
    assert_eq!(
        track.provider,
        glance_core::media::MediaProvider::MediaRemote
    );
}

#[test]
fn parses_stream_wrapper_and_decodes_bounded_artwork() {
    let line = format!(
        r#"{{"type":"data","diff":false,"payload":{{"playbackRate":1,"album":"","elapsedTime":5.0,"timestamp":"2026-11-25T08:53:44Z","bundleIdentifier":"{HELIUM_BUNDLE}","processIdentifier":1603,"title":"Streamed","duration":120.0,"artist":"","contentItemIdentifier":"item-1","playing":true,"artworkData":"{ONE_PIXEL_PNG_B64}","artworkMimeType":"image/png"}}}}"#
    );
    let AdapterEvent::Snapshot(snapshot) = parse_track(&line) else {
        panic!("expected parsed stream snapshot");
    };
    let snapshot = *snapshot;
    assert_eq!(snapshot.track.title, "Streamed");
    let artwork = snapshot.artwork.expect("valid 1px PNG must decode");
    assert_eq!(artwork.width, 1);
    assert_eq!(artwork.height, 1);
    assert!(artwork.rgba.len() <= glance_core::media::ARTWORK_MAX_BYTES);
}

#[test]
fn paused_browser_payload_stays_paused_with_elapsed_position() {
    let line = payload("Paused Track", "", false);
    let AdapterEvent::Snapshot(snapshot) = parse_track(&line) else {
        panic!("expected parsed paused snapshot");
    };
    let snapshot = *snapshot;
    assert_eq!(snapshot.track.playback_state, PlaybackState::Paused);
    assert!((snapshot.track.position_secs - 21.046602).abs() < 1e-3);
    assert!(snapshot.artwork.is_none());
}

#[test]
fn empty_or_metadata_free_payload_clears_the_system_source() {
    for line in [
        r#"{"type":"data","diff":false,"payload":{}}"#,
        r#"{"playbackRate":0,"playing":false,"title":"","artist":"","bundleIdentifier":""}"#,
    ] {
        assert!(
            matches!(parse_adapter_line(line), AdapterEvent::Cleared),
            "payload without metadata must clear the system source: {line}"
        );
    }
}

#[test]
fn malformed_and_oversized_lines_are_rejected_without_allocation() {
    assert!(matches!(
        parse_adapter_line("not-json"),
        AdapterEvent::Ignored
    ));
    assert!(matches!(
        parse_adapter_line(r#"{"type":"data","diff":false,"payload":"wrong"}"#),
        AdapterEvent::Ignored
    ));
    assert!(matches!(
        parse_adapter_line(r#"{"type":"log","payload":{"title":"not a track"}}"#),
        AdapterEvent::Ignored
    ));
    let oversized = format!(
        r#"{{"title":"{}"}}"#,
        "x".repeat(ADAPTER_MAX_LINE_BYTES + 1)
    );
    assert!(matches!(
        parse_adapter_line(&oversized),
        AdapterEvent::Ignored
    ));
}

#[test]
fn oversized_and_malformed_artwork_is_dropped_but_track_survives() {
    let huge = "A".repeat(ADAPTER_MAX_ARTWORK_BYTES + 16);
    let oversized = format!(
        r#"{{"title":"Huge Art","artist":"","playing":true,"bundleIdentifier":"{HELIUM_BUNDLE}","artworkData":"{huge}","artworkMimeType":"image/jpeg"}}"#
    );
    let AdapterEvent::Snapshot(snapshot) = parse_track(&oversized) else {
        panic!("oversized artwork must not drop the track");
    };
    let snapshot = *snapshot;
    assert_eq!(snapshot.track.title, "Huge Art");
    assert!(snapshot.artwork.is_none());

    let malformed = format!(
        r#"{{"title":"Bad Art","artist":"","playing":true,"bundleIdentifier":"{HELIUM_BUNDLE}","artworkData":"%%%%not-base64%%%%","artworkMimeType":"image/png"}}"#
    );
    let AdapterEvent::Snapshot(snapshot) = parse_track(&malformed) else {
        panic!("malformed artwork must not drop the track");
    };
    let snapshot = *snapshot;
    assert_eq!(snapshot.track.title, "Bad Art");
    assert!(snapshot.artwork.is_none());
}

#[test]
fn unknown_system_sources_get_readable_labels_and_never_generic_now_playing_when_bundle_is_known() {
    assert_eq!(system_source_label(Some("net.imput.helium")), "Helium");
    assert_eq!(
        system_source_label(Some("com.google.Chrome")),
        "Google Chrome"
    );
    assert_eq!(system_source_label(Some("com.apple.Safari")), "Safari");
    assert_eq!(
        system_source_label(Some("com.example.SomePlayer")),
        "SomePlayer"
    );
    assert_eq!(system_source_label(None), "Now Playing");
    assert_eq!(system_source_label(Some("")), "Now Playing");
}

#[test]
fn helper_status_is_disabled_by_default_and_reports_measured_memory() {
    let default = MediaHelperInfo::default();
    assert_eq!(default.status, MediaHelperStatus::Disabled);
    assert_eq!(default.status_label(), "Disabled");
    assert_eq!(default.memory_bytes, None);

    let active = MediaHelperInfo::active(24 * 1024 * 1024);
    assert_eq!(active.status, MediaHelperStatus::Active);
    assert_eq!(active.status_label(), "Active");
    assert!((active.memory_mb().expect("measured helper memory") - 24.0).abs() < 1e-6);

    let unavailable = MediaHelperInfo::unavailable("adapter health check failed", None);
    assert_eq!(unavailable.status, MediaHelperStatus::Unavailable);
    assert_eq!(unavailable.status_label(), "Unavailable");
    assert_eq!(
        unavailable.detail.as_deref(),
        Some("adapter health check failed")
    );
}

#[test]
fn browser_system_media_is_enabled_by_default_for_fresh_installs() {
    assert!(
        AppConfig::default().universal_media_remote,
        "fresh installs must enable Browser & System Media by default"
    );
}
